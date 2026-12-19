use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use pumpkin_config::TelemetryConfig;
use pumpkin_core::{
    PumpkinServer, STOP_INTERRUPT,
    data::VanillaData,
    entity::EntityBase,
    net::{PacketRateLimiter, java::pending::PendingConnection},
    plugin::{BoxFuture, EventPriority, EventRwHandler, events::world::chunk_send::ChunkSend},
    serve_java_connection,
    server::Server,
};
use tokio::time::timeout;
use tokio_util::task::AbortOnDropHandle;

use crate::{bot::HeadlessBot, harness};

const STOP_TIMEOUT: Duration = Duration::from_secs(30);

fn connect(server: &Arc<Server>, id: u64) -> (tokio::io::DuplexStream, AbortOnDropHandle<()>) {
    let (client, transport) = tokio::io::duplex(64 * 1024);
    let (read, write) = tokio::io::split(transport);
    let pending = PendingConnection::from_transport(
        Box::new(read),
        Box::new(write),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        id,
        PacketRateLimiter::from_config(&server.advanced_config.networking.java.packet_limiter),
        Arc::downgrade(server),
    );
    (
        client,
        AbortOnDropHandle::new(tokio::spawn(serve_java_connection(server.clone(), pending))),
    )
}

struct HoldFirstChunk {
    connection: tokio::task::Id,
    entered: tokio::sync::Notify,
}

impl EventRwHandler<ChunkSend> for HoldFirstChunk {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut ChunkSend) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if tokio::task::try_id() == Some(self.connection) {
                self.entered.notify_one();
                std::future::pending::<()>().await;
            }
        })
    }
}

async fn interrupt_first_join(server: &Arc<Server>) -> Result<uuid::Uuid, String> {
    let (client, connection) = connect(server, 1);
    // Only stall the initial send, never the tick thread's chunk batches.
    let hold = Arc::new(HoldFirstChunk {
        connection: connection.abort_handle().id(),
        entered: tokio::sync::Notify::new(),
    });
    server
        .plugin_manager
        .register_blocking(hold.clone(), EventPriority::Normal, None);
    let (read, write) = tokio::io::split(client);
    let join = HeadlessBot::join(Box::new(read), Box::new(write), 0, "EmbeddedBot");
    let mut join = Box::pin(join);
    tokio::select! {
        () = hold.entered.notified() => {}
        result = &mut join => return Err(result.err().unwrap_or_else(|| "Joined before the first chunk".into())),
    }
    let player = server
        .get_player_by_name("EmbeddedBot")
        .ok_or("Missing joining player")?;
    let world = player.world();
    let center = player.get_entity().chunk_pos.load();
    let id = player.gameprofile.id;
    drop(join);
    timeout(Duration::from_secs(10), connection)
        .await
        .map_err(|_| "Disconnected client stuck sending the first chunk")?
        .map_err(|err| format!("Interrupted connection task failed: {err}"))?;
    if server.get_player_by_uuid(id).is_some()
        || world.level.is_chunk_watched(&center)
        || player
            .held_chunk_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    {
        return Err("Interrupted join left a player, chunk watcher or ticket behind".into());
    }
    Ok(id)
}

pub async fn run_embedded_stop_test(summary_lines: &mut Vec<String>) -> Result<(), String> {
    let test_start = Instant::now();
    let temp_dir = tempfile::tempdir()
        .map_err(|err| format!("Failed to create embedded world directory: {err}"))?;
    let (basic_config, mut advanced_config) = harness::test_configs(&temp_dir);
    advanced_config.networking.java.enabled = false;
    advanced_config.player_data.save_player_data = true;
    let telemetry_config = TelemetryConfig {
        enabled: false,
        ..Default::default()
    };

    let pumpkin_server = PumpkinServer::new(
        basic_config,
        advanced_config,
        telemetry_config,
        VanillaData::default(),
        Vec::new(),
        false,
    )
    .await
    .map_err(|err| format!("Failed to initialize embedded server: {err}"))?;
    let server = pumpkin_server.server.clone();
    harness::prepare_spawn_chunk(&server).await;

    let session = async {
        let id = interrupt_first_join(&server).await?;
        let (client, connection) = connect(&server, 2);
        let (client_read, client_write) = tokio::io::split(client);
        let bot = HeadlessBot::join(
            Box::new(client_read),
            Box::new(client_write),
            0,
            "EmbeddedBot",
        )
        .await?;
        let player_id = server
            .get_all_players()
            .first()
            .map(|player| player.gameprofile.id);
        if player_id != Some(id) {
            return Err("EmbeddedBot did not rejoin with the same UUID".to_string());
        }
        let path = server
            .basic_config
            .get_world_path()
            .join("players/data")
            .join(format!("{id}.dat"));
        std::fs::remove_file(&path).map_err(|err| format!("Missing disconnect save: {err}"))?;
        Ok((bot, path, connection))
    };
    let ((), joined) = timeout(STOP_TIMEOUT * 2, async {
        tokio::join!(pumpkin_server.start(), async {
            let result = timeout(STOP_TIMEOUT, session).await;
            server.stop();
            result
        })
    })
    .await
    .map_err(|_| "Embedded server did not finish stopping".to_string())?;
    let (_bot, player_data, connection) = joined.map_err(|_| "Embedded login timed out")??;

    timeout(STOP_TIMEOUT, connection)
        .await
        .map_err(|_| "Embedded connection did not end after stop".to_string())?
        .map_err(|err| format!("Embedded connection task failed: {err}"))?;

    if STOP_INTERRUPT.is_cancelled() {
        return Err("Stopping the embedded server stopped the whole process".to_string());
    }

    if !player_data.exists() {
        return Err(format!(
            "Embedded server did not save {}",
            player_data.display()
        ));
    }

    summary_lines.push(format!(
        "[PASS] bot:embedded_stop ({}ms)",
        test_start.elapsed().as_millis()
    ));
    Ok(())
}
