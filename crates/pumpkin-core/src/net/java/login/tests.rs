use std::{net::Ipv4Addr, time::Duration};

use bytes::Bytes;
use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_protocol::{
    ClientPacket, RawPacket, ServerPacket, VarInt,
    java::{
        client::{
            config::CFinishConfig,
            login::{CLoginDisconnect, CLoginPluginRequest, CLoginSuccess, CSetCompression},
            status::CStatusResponse,
        },
        packet_decoder::TCPNetworkDecoder,
        server::{
            config::SAcknowledgeFinishConfig,
            login::{SLoginAcknowledged, SOptionsApplied},
            status::SStatusRequest,
        },
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};
use pumpkin_util::version::JavaMinecraftVersion;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey, pkcs8::DecodePublicKey};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    net::TcpListener,
};

use super::*;
use crate::{
    data::VanillaData,
    net::PacketRateLimiter,
    plugin::{
        BoxFuture, DynEventHandler, EventPriority, EventRwHandler, HandlerFailed, Payload,
        QueuedEvent,
        api::events::{
            player::player_authentication_failed::{
                LoginDecision, PlayerAuthenticationFailedEvent,
            },
            server::packet::{
                JavaConnectionPacketReceivedEvent, JavaConnectionPacketSentEvent,
                MAX_EXTRA_RECEIVED_PACKETS,
            },
        },
    },
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: [u8; 16] = [7; 16];

/// An offline server that still encrypts, so no session server is involved.
async fn encrypting_server(
    folder: &tempfile::TempDir,
) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    login_server(folder, None, true).await
}

/// Authenticates against `session_server`, or is offline without one.
async fn login_server(
    folder: &tempfile::TempDir,
    session_server: Option<String>,
    encryption: bool,
) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    let basic = BasicConfiguration {
        default_level_name: folder.path().to_string_lossy().into_owned(),
        allow_nether: false,
        allow_end: false,
        ..Default::default()
    };
    let mut advanced = AdvancedConfiguration::default();
    advanced.networking.java.online_mode = session_server.is_some();
    advanced.networking.java.authentication.url = session_server;
    advanced.networking.java.encryption = encryption;
    advanced.networking.bedrock.online_mode = false;
    Ok(Server::new(
        basic,
        advanced,
        TelemetryConfig::default(),
        VanillaData::default(),
        Vec::new(),
    )
    .await?)
}

/// A connection of a `version` client in the login state, and what its client receives.
fn login_connection(
    server: &Arc<Server>,
    version: JavaMinecraftVersion,
) -> (PendingConnection, TCPNetworkDecoder<DuplexStream>) {
    let (transport, peer) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(transport);
    let connection = PendingConnection::from_transport(
        Box::new(read),
        Box::new(write),
        (Ipv4Addr::LOCALHOST, 0).into(),
        0,
        PacketRateLimiter::new(false, 0.0, 0.0),
        Arc::downgrade(server),
    );
    connection.version.store(version);
    connection.connection_state.store(ConnectionState::Login);
    (connection, TCPNetworkDecoder::new(peer))
}

async fn receive(
    client: &mut TCPNetworkDecoder<DuplexStream>,
) -> Result<RawPacket, Box<dyn std::error::Error>> {
    Ok(tokio::time::timeout(Duration::from_secs(10), client.get_raw_packet()).await??)
}

/// `packet` as it reaches core, in `layout`.
fn serverbound<P: ClientPacket + MultiVersionJavaPacket>(
    packet: &P,
    layout: JavaMinecraftVersion,
) -> Result<RawPacket, Box<dyn std::error::Error>> {
    let mut payload = Vec::new();
    packet.write_packet_data(&mut payload, &layout)?;
    Ok(RawPacket {
        id: P::to_id(layout),
        payload: Bytes::from(payload),
    })
}

/// Clients before 26.4 log in with RSA and a verify token, in the 26.3 layout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clients_before_26_4_log_in_with_rsa() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = encrypting_server(&folder).await?;
    let (mut connection, mut client) = login_connection(&server, JavaMinecraftVersion::V_26_3);

    let start = SLoginStart {
        name: "Steve".into(),
        uuid: Uuid::from_u128(1),
    };
    let start = serverbound(&start, CURRENT_MC_VERSION)?;
    assert!(connection.handle_packet(&server, &start).await?.is_none());

    let packet = receive(&mut client).await?;
    assert_eq!(packet.id, CEncryptionRequest::to_id(CURRENT_MC_VERSION));
    let mut payload = &packet.payload[..];
    let request = CEncryptionRequest::read(&mut payload, &JavaMinecraftVersion::V_26_3)?;
    assert!(payload.is_empty());
    assert_eq!(request.verify_token.len(), 4);

    let key = RsaPublicKey::from_public_key_der(request.public_key)?;
    let encrypt = |data: &[u8]| key.encrypt(&mut rand::rng(), Pkcs1v15Encrypt, data);
    let response = SEncryptionResponse::Rsa {
        shared_secret: encrypt(&SECRET)?.into_boxed_slice(),
        verify_token: encrypt(request.verify_token)?.into_boxed_slice(),
    };
    let response = serverbound(&response, JavaMinecraftVersion::V_26_3)?;
    assert!(
        connection
            .handle_packet(&server, &response)
            .await?
            .is_none()
    );
    assert!(!connection.is_closed());
    assert!(connection.login_success_sent);

    // What follows is encrypted with the shared secret.
    client.set_encryption(&SECRET, &SECRET)?;
    assert_eq!(
        receive(&mut client).await?.id,
        CSetCompression::to_id(CURRENT_MC_VERSION)
    );

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}

/// The client must not learn from the rejection how its data decrypted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rsa_rejections_look_the_same() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = encrypting_server(&folder).await?;

    let mut rejections = Vec::new();
    for case in ["token size", "token value", "secret size", "secret length"] {
        let (mut connection, mut client) = login_connection(&server, JavaMinecraftVersion::V_26_3);
        let start = SLoginStart {
            name: "Steve".into(),
            uuid: Uuid::from_u128(1),
        };
        let start = serverbound(&start, CURRENT_MC_VERSION)?;
        assert!(connection.handle_packet(&server, &start).await?.is_none());
        let packet = receive(&mut client).await?;
        let request =
            CEncryptionRequest::read(&mut &packet.payload[..], &JavaMinecraftVersion::V_26_3)?;

        let key = RsaPublicKey::from_public_key_der(request.public_key)?;
        let encrypt = |data: &[u8]| key.encrypt(&mut rand::rng(), Pkcs1v15Encrypt, data);
        // Not as long as the key; the RSA crate hides invalid padding itself.
        let invalid = vec![0];
        let token = encrypt(request.verify_token)?;
        let (shared_secret, verify_token) = match case {
            "token size" => (encrypt(&SECRET)?, invalid),
            "token value" => (encrypt(&SECRET)?, encrypt(b"wrong")?),
            "secret size" => (invalid, token),
            _ => (encrypt(&SECRET[1..])?, token),
        };
        let response = SEncryptionResponse::Rsa {
            shared_secret: shared_secret.into_boxed_slice(),
            verify_token: verify_token.into_boxed_slice(),
        };
        let response = serverbound(&response, JavaMinecraftVersion::V_26_3)?;
        assert!(matches!(
            connection.handle_packet(&server, &response).await?,
            Some(PacketHandlerResult::Stop)
        ));
        let rejection = receive(&mut client).await?;
        rejections.push((case, rejection.id, rejection.payload));
    }
    for (case, id, payload) in &rejections {
        assert_eq!(
            (id, payload),
            (&rejections[0].1, &rejections[0].2),
            "{case}"
        );
    }

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}

/// Current clients keep the key exchange and its layout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn current_clients_get_the_key_exchange() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = encrypting_server(&folder).await?;
    let (mut connection, mut client) = login_connection(&server, CURRENT_MC_VERSION);

    let start = SLoginStart {
        name: "Steve".into(),
        uuid: Uuid::from_u128(1),
    };
    let start = serverbound(&start, CURRENT_MC_VERSION)?;
    assert!(connection.handle_packet(&server, &start).await?.is_none());

    let packet = receive(&mut client).await?;
    let mut payload = &packet.payload[..];
    let request = CEncryptionRequest::read(&mut payload, &CURRENT_MC_VERSION)?;
    assert!(payload.is_empty());
    assert!(request.verify_token.is_empty());
    assert!(connection.session_key_exchange.is_some());

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}

const QUERY_CHANNEL: &str = "test:key";
const ACCEPTED_ID: Uuid = Uuid::from_u128(42);

/// Accepts clients that echo the server hash back.
struct AcceptEcho;

impl EventRwHandler<PlayerAuthenticationFailedEvent> for AcceptEcho {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerAuthenticationFailedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let hash = Bytes::from(event.server_hash.clone());
            match &event.answer {
                None => {
                    event.decision = LoginDecision::Query {
                        channel: QUERY_CHANNEL.to_string(),
                        data: hash,
                    };
                }
                Some(answer) if answer.data.as_ref() == Some(&hash) => {
                    event.decision = LoginDecision::Accept {
                        uuid: ACCEPTED_ID,
                        name: "~Steve".to_string(),
                    };
                }
                Some(_) => {}
            }
        })
    }
}

fn register_accept_echo(server: &Server) {
    server
        .plugin_manager
        .register_blocking::<PlayerAuthenticationFailedEvent, _>(
            Arc::new(AcceptEcho),
            EventPriority::Normal,
            None,
        );
}

/// The message id, channel and data of a login query.
fn read_query(packet: &RawPacket) -> Result<(VarInt, String, Vec<u8>), Box<dyn std::error::Error>> {
    assert_eq!(packet.id, CLoginPluginRequest::to_id(CURRENT_MC_VERSION));
    let mut payload = &packet.payload[..];
    let id = payload.get_var_int()?;
    let channel = payload.get_str()?.into_string();
    Ok((id, channel, payload.to_vec()))
}

/// A player the session server does not know joins once the plugin accepts its answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_decides_on_unverified_logins() -> TestResult {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let session_server = format!("http://{}/", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream.read(&mut [0; 1024]).await;
            let _ = stream
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await;
        }
    });
    let folder = tempfile::tempdir()?;
    let server = login_server(&folder, Some(session_server), true).await?;
    register_accept_echo(&server);

    for accepted in [true, false] {
        let (mut connection, mut client) = login_connection(&server, JavaMinecraftVersion::V_26_3);
        let start = SLoginStart {
            name: "Steve".into(),
            uuid: Uuid::from_u128(1),
        };
        let start = serverbound(&start, CURRENT_MC_VERSION)?;
        assert!(connection.handle_packet(&server, &start).await?.is_none());
        let packet = receive(&mut client).await?;
        let request =
            CEncryptionRequest::read(&mut &packet.payload[..], &JavaMinecraftVersion::V_26_3)?;
        let key = RsaPublicKey::from_public_key_der(request.public_key)?;
        let encrypt = |data: &[u8]| key.encrypt(&mut rand::rng(), Pkcs1v15Encrypt, data);
        let response = SEncryptionResponse::Rsa {
            shared_secret: encrypt(&SECRET)?.into_boxed_slice(),
            verify_token: encrypt(request.verify_token)?.into_boxed_slice(),
        };
        let response = serverbound(&response, JavaMinecraftVersion::V_26_3)?;
        assert!(
            connection
                .handle_packet(&server, &response)
                .await?
                .is_none()
        );
        client.set_encryption(&SECRET, &SECRET)?;

        let (message_id, channel, hash) = read_query(&receive(&mut client).await?)?;
        assert_eq!(channel, QUERY_CHANNEL);
        assert!(!connection.login_success_sent);
        let answer = SLoginPluginResponse {
            message_id,
            data: accepted.then(|| hash.into_boxed_slice()),
        };
        let answer = serverbound(&answer, CURRENT_MC_VERSION)?;
        let result = connection.handle_packet(&server, &answer).await?;
        assert_eq!(result.is_none(), accepted);
        assert_eq!(connection.login_success_sent, accepted);
        if accepted {
            let profile = connection.gameprofile.as_ref().ok_or("no profile")?;
            assert_eq!((profile.id, profile.name.as_str()), (ACCEPTED_ID, "~Steve"));
        }
    }

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}

/// Acknowledging options that were never sent must not finish a login the plugin still decides on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undecided_logins_cannot_be_finished_by_the_client() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = encrypting_server(&folder).await?;
    register_accept_echo(&server);
    let (mut connection, mut client) = login_connection(&server, CURRENT_MC_VERSION);

    let start = SLoginStart {
        name: "Steve".into(),
        uuid: Uuid::from_u128(1),
    };
    let start = serverbound(&start, CURRENT_MC_VERSION)?;
    assert!(connection.handle_packet(&server, &start).await?.is_none());
    receive(&mut client).await?;
    assert!(
        connection
            .handle_authentication_failed(
                &server,
                StreamKeys::from_shared_secret(SECRET),
                "hash".to_string(),
                None,
            )
            .await
            .is_none()
    );
    read_query(&receive(&mut client).await?)?;

    let applied = RawPacket {
        id: SOptionsApplied::to_id(CURRENT_MC_VERSION),
        payload: Bytes::new(),
    };
    assert!(matches!(
        connection.handle_packet(&server, &applied).await?,
        Some(PacketHandlerResult::Stop)
    ));
    assert!(!connection.login_success_sent);

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}

/// Changes how login queries are sent.
struct RewriteQuery(Rewrite);

type Rewrite = fn(&mut JavaConnectionPacketSentEvent);

impl EventRwHandler<JavaConnectionPacketSentEvent> for RewriteQuery {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut JavaConnectionPacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id == CLoginPluginRequest::to_id(CURRENT_MC_VERSION) {
                (self.0)(event);
            }
        })
    }
}

fn rejected_login(server: &Arc<Server>) -> (PendingConnection, TCPNetworkDecoder<DuplexStream>) {
    let (mut connection, client) = login_connection(server, JavaMinecraftVersion::V_26_3);
    connection.gameprofile = Some(GameProfile {
        id: Uuid::from_u128(1),
        name: "Steve".to_string(),
        properties: ArcSwap::new(Arc::new(Vec::new())),
        profile_actions: None,
    });
    (connection, client)
}

async fn reject(
    connection: &mut PendingConnection,
    server: &Arc<Server>,
) -> Option<PacketHandlerResult> {
    connection
        .handle_authentication_failed(
            server,
            StreamKeys::from_shared_secret(SECRET),
            "hash".to_string(),
            None,
        )
        .await
}

/// The client never answers a query it did not get, so the login must not wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_delivered_login_queries_are_awaited() -> TestResult {
    const UNRELATED: i32 = 5;
    let rewrites: [(Rewrite, bool); 5] = [
        (|event| event.cancelled = true, false),
        (
            |event| {
                event.cancelled = true;
                event.extra_packets.push((UNRELATED, Bytes::new()));
            },
            false,
        ),
        (|event| event.packet_id = UNRELATED, false),
        // Another query. The awaited message id is random.
        (
            |event| event.payload = Bytes::from_static(b"\0\x01a"),
            false,
        ),
        (
            |event| {
                event.cancelled = true;
                let query = (event.packet_id, event.payload.clone());
                event.extra_packets.push(query);
            },
            true,
        ),
    ];
    for (rewrite, delivered) in rewrites {
        let folder = tempfile::tempdir()?;
        let server = encrypting_server(&folder).await?;
        register_accept_echo(&server);
        server
            .plugin_manager
            .register_blocking::<JavaConnectionPacketSentEvent, _>(
                Arc::new(RewriteQuery(rewrite)),
                EventPriority::Normal,
                None,
            );
        let (mut connection, _client) = rejected_login(&server);
        assert_eq!(reject(&mut connection, &server).await.is_none(), delivered);
        assert_eq!(connection.pending_plugin_login.is_some(), delivered);

        for world in server.worlds.load().iter() {
            world.level.shutdown().await;
        }
    }
    Ok(())
}

struct Accept;

impl EventRwHandler<PlayerAuthenticationFailedEvent> for Accept {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerAuthenticationFailedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.decision = LoginDecision::Accept {
                uuid: ACCEPTED_ID,
                name: "~Steve".to_string(),
            };
        })
    }
}

struct Crash;

impl DynEventHandler for Crash {
    fn handle_dyn<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: QueuedEvent,
    ) -> BoxFuture<'a, Result<(), HandlerFailed>> {
        Box::pin(async { Err(HandlerFailed) })
    }

    fn is_blocking(&self) -> bool {
        true
    }

    fn get_priority(&self) -> &EventPriority {
        &EventPriority::Normal
    }
}

/// A handler that accepts cannot override the failure of another one, before or after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_handlers_deny_the_login_in_any_order() -> TestResult {
    // Whether each handler accepts. The others crash.
    let orders: [&[bool]; 3] = [&[true], &[true, false], &[false, true]];
    for handlers in orders {
        let folder = tempfile::tempdir()?;
        let server = encrypting_server(&folder).await?;
        let plugins = &server.plugin_manager;
        for accepts in handlers {
            if *accepts {
                plugins.register_blocking::<PlayerAuthenticationFailedEvent, _>(
                    Arc::new(Accept),
                    EventPriority::Normal,
                    None,
                );
            } else {
                let crash: Arc<dyn DynEventHandler> = Arc::new(Crash);
                plugins.register_dyn(PlayerAuthenticationFailedEvent::get_name_static(), &crash);
            }
        }
        let accepted = !handlers.contains(&false);
        let (mut connection, mut client) = rejected_login(&server);
        assert_eq!(reject(&mut connection, &server).await.is_none(), accepted);
        assert_eq!(connection.login_success_sent, accepted);
        if !accepted {
            assert_eq!(
                receive(&mut client).await?.id,
                CLoginDisconnect::to_id(CURRENT_MC_VERSION)
            );
        }

        for world in server.worlds.load().iter() {
            world.level.shutdown().await;
        }
    }
    Ok(())
}

/// Replaces every packet with `packets`.
struct Replace(Vec<(i32, Bytes)>);

impl EventRwHandler<JavaConnectionPacketReceivedEvent> for Replace {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut JavaConnectionPacketReceivedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.cancelled = true;
            event.extra_packets.clone_from(&self.0);
        })
    }
}

/// More extra packets than allowed refuse the received packet with a disconnect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_many_extra_login_packets_disconnect() -> TestResult {
    use crate::plugin::server::packet::MAX_EXTRA_RECEIVED_PACKETS;

    let folder = tempfile::tempdir()?;
    let server = login_server(&folder, None, false).await?;
    // Ignored one by one
    let unknown = (i32::MAX, Bytes::new());
    server.plugin_manager.register_blocking(
        Arc::new(Replace(vec![unknown; MAX_EXTRA_RECEIVED_PACKETS + 1])),
        EventPriority::Normal,
        None,
    );

    let (mut connection, _client) = login_connection(&server, JavaMinecraftVersion::V_26_3);
    let unknown = RawPacket {
        id: i32::MAX,
        payload: Bytes::new(),
    };
    let result = connection.handle_packet(&server, &unknown).await?;
    assert!(matches!(result, Some(PacketHandlerResult::Stop)));
    assert!(connection.is_closed());
    assert_eq!(connection.connection_state.load(), ConnectionState::Login);

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}

/// A plugin can answer for a client that does not know a part of the login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extra_packets_continue_the_login() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = login_server(&folder, None, false).await?;
    let start = SLoginStart {
        name: "Steve".into(),
        uuid: Uuid::from_u128(1),
    };
    let start = serverbound(&start, CURRENT_MC_VERSION)?;
    let acknowledged = (SLoginAcknowledged::to_id(CURRENT_MC_VERSION), Bytes::new());
    server.plugin_manager.register_blocking(
        Arc::new(Replace(vec![(start.id, start.payload), acknowledged])),
        EventPriority::Normal,
        None,
    );

    let (mut connection, _client) = login_connection(&server, JavaMinecraftVersion::V_26_3);
    let unknown = RawPacket {
        id: i32::MAX,
        payload: Bytes::new(),
    };
    assert!(connection.handle_packet(&server, &unknown).await?.is_none());
    assert!(!connection.is_closed());
    // The acknowledgement is only valid after the login start
    assert_eq!(connection.connection_state.load(), ConnectionState::Config);

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}

/// Answers packets with the id `to` in `state` with `replies`.
struct Reply {
    to: i32,
    state: ConnectionState,
    replies: Vec<(i32, Bytes)>,
}

impl EventRwHandler<JavaConnectionPacketSentEvent> for Reply {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut JavaConnectionPacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id == self.to && event.state == self.state {
                event.replies.extend_from_slice(&self.replies);
            }
        })
    }
}

/// Logs in a client without a configuration state, whose packets `replies` answer. Also returns
/// whether it went through the configuration.
async fn login_with_replies(
    replies: Vec<Reply>,
) -> Result<(Option<PacketHandlerResult>, bool), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = login_server(&folder, None, false).await?;
    for reply in replies {
        server
            .plugin_manager
            .register_blocking(Arc::new(reply), EventPriority::Normal, None);
    }

    let (mut connection, mut client) = login_connection(&server, JavaMinecraftVersion::V_1_20);
    let start = SLoginStart {
        name: "Steve".into(),
        uuid: Uuid::from_u128(1),
    };
    let start = serverbound(&start, CURRENT_MC_VERSION)?;
    let read = tokio::spawn(async move { while client.get_raw_packet().await.is_ok() {} });
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        connection.handle_packet(&server, &start),
    )
    .await??;
    read.abort();

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok((result, connection.finish_config_sent))
}

/// A plugin can go through the configuration for clients that do not have one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replies_to_sent_packets_continue_the_login() -> TestResult {
    let acknowledged = SLoginAcknowledged::to_id(CURRENT_MC_VERSION);
    let finished = SAcknowledgeFinishConfig::to_id(CURRENT_MC_VERSION);
    let (result, configured) = login_with_replies(vec![
        Reply {
            to: CLoginSuccess::to_id(CURRENT_MC_VERSION),
            state: ConnectionState::Login,
            replies: vec![(acknowledged, Bytes::new())],
        },
        Reply {
            to: CFinishConfig::to_id(CURRENT_MC_VERSION),
            state: ConnectionState::Config,
            replies: vec![(finished, Bytes::new())],
        },
    ])
    .await?;
    assert!(matches!(result, Some(PacketHandlerResult::ReadyToPlay(..))));
    assert!(configured);
    Ok(())
}

/// The limit also holds for the packet that would let the client into play.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_many_replies_to_the_login_success_disconnect() -> TestResult {
    let (result, _) = login_with_replies(vec![Reply {
        to: CLoginSuccess::to_id(CURRENT_MC_VERSION),
        state: ConnectionState::Login,
        replies: vec![(0, Bytes::new()); MAX_EXTRA_RECEIVED_PACKETS + 1],
    }])
    .await?;
    assert!(matches!(result, Some(PacketHandlerResult::Stop)));
    Ok(())
}

/// A reply that causes the packet it answers again must not go on forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endless_replies_disconnect() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = login_server(&folder, None, false).await?;
    let request = SStatusRequest::to_id(CURRENT_MC_VERSION);
    server.plugin_manager.register_blocking(
        Arc::new(Reply {
            to: CStatusResponse::to_id(CURRENT_MC_VERSION),
            state: ConnectionState::Status,
            replies: vec![(request, Bytes::new())],
        }),
        EventPriority::Normal,
        None,
    );

    let (mut connection, mut client) = login_connection(&server, JavaMinecraftVersion::V_26_3);
    connection.connection_state.store(ConnectionState::Status);
    let request = RawPacket {
        id: request,
        payload: Bytes::new(),
    };
    let read = tokio::spawn(async move { while client.get_raw_packet().await.is_ok() {} });
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        connection.handle_packet(&server, &request),
    )
    .await??;
    assert!(matches!(result, Some(PacketHandlerResult::Stop)));
    assert!(connection.is_closed());
    read.abort();

    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
    Ok(())
}
