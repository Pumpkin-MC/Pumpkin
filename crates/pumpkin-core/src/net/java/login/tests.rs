use std::{net::Ipv4Addr, time::Duration};

use bytes::Bytes;
use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_protocol::{
    ClientPacket, RawPacket, ServerPacket,
    java::{
        client::login::CSetCompression, packet_decoder::TCPNetworkDecoder,
        server::login::SLoginAcknowledged,
    },
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::version::JavaMinecraftVersion;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey, pkcs8::DecodePublicKey};
use tokio::io::DuplexStream;

use super::*;
use crate::{
    data::VanillaData,
    net::PacketRateLimiter,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::JavaConnectionPacketReceivedEvent,
    },
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: [u8; 16] = [7; 16];

/// An offline server that still encrypts, so no session server is involved.
async fn encrypting_server(
    folder: &tempfile::TempDir,
) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    offline_server(folder, true).await
}

async fn offline_server(
    folder: &tempfile::TempDir,
    encryption: bool,
) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    let basic = BasicConfiguration {
        default_level_name: folder.path().to_string_lossy().into_owned(),
        allow_nether: false,
        allow_end: false,
        ..Default::default()
    };
    let mut advanced = AdvancedConfiguration::default();
    advanced.networking.java.online_mode = false;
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
    let server = offline_server(&folder, false).await?;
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
    let server = offline_server(&folder, false).await?;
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
