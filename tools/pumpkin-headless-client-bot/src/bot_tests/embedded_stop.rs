use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_config::TelemetryConfig;
use pumpkin_core::{
    PumpkinServer, STOP_INTERRUPT,
    data::VanillaData,
    entity::EntityBase,
    net::{PacketRateLimiter, java::pending::PendingConnection},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        events::{player::player_join::PlayerJoinEvent, world::chunk_send::ChunkSend},
    },
    serve_java_connection,
    server::Server,
};
use tokio::time::timeout;
use tokio_util::task::AbortOnDropHandle;

use crate::{bot::HeadlessBot, harness};

const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const JOIN_HOOK_XP_LEVEL: i32 = 7;

#[derive(Default)]
struct RewardAndDisconnect(AtomicBool);

impl EventRwHandler<PlayerJoinEvent> for RewardAndDisconnect {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerJoinEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.0.swap(true, Ordering::Relaxed)
                && let Some(client) = event.player.client.java()
            {
                event.player.set_experience_level(JOIN_HOOK_XP_LEVEL, false);
                client.close();
            }
        })
    }
}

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
    let level = &server
        .get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD)
        .level;
    let tickets = || {
        level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ticket
            .clone()
    };
    let before = tickets();
    let (client, connection) = connect(server, 1);
    // Spawn awaits its center ChunkSend inline; tick-driven batches run elsewhere.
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
    // The bot waits for the initial position, which follows the center chunk send.
    tokio::select! {
        () = hold.entered.notified() => {}
        result = &mut join => {
            result?;
            return Err("EmbeddedBot received its initial position before the chunk barrier".into());
        }
    }
    let player = server
        .get_player_by_name("EmbeddedBot")
        .ok_or("Missing joining player")?;
    let client = player.client.java().ok_or("Expected a Java connection")?;
    if client
        .player
        .load()
        .as_ref()
        .as_ref()
        .is_none_or(|registered| !Arc::ptr_eq(registered, &player))
    {
        return Err("The stalled Java connection was not linked to the joining player".into());
    }
    let world = player.world();
    let view = player.watched_section.load();
    let center = player.get_entity().chunk_pos.load();
    if view.center != center
        || view.all_chunks_within().len() <= 1
        || !view
            .all_chunks_within()
            .all(|pos| world.level.is_chunk_watched(&pos))
        || tickets().get(&center) == before.get(&center)
    {
        return Err("First chunk stalled before the player's view was installed".into());
    }
    let id = player.gameprofile.id;
    server
        .player_data_storage
        .save_all_players(server)
        .map_err(|e| e.to_string())?;
    server
        .advancement_manager
        .save_all_players(&server.get_all_players())
        .await
        .map_err(|e| e.to_string())?;
    drop(join);
    timeout(Duration::from_secs(10), connection)
        .await
        .map_err(|_| "Disconnected client stuck sending the first chunk")?
        .map_err(|err| format!("Interrupted connection task failed: {err}"))?;
    if server.get_player_by_uuid(id).is_some()
        || view
            .all_chunks_within()
            .any(|pos| world.level.is_chunk_watched(&pos))
        || tickets().get(&center) != before.get(&center)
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

async fn disconnect_from_join_hook(server: &Arc<Server>) -> Result<(), String> {
    server.plugin_manager.register_blocking(
        Arc::new(RewardAndDisconnect::default()),
        EventPriority::Normal,
        None,
    );
    let (client, mut connection) = connect(server, 2);
    let (read, write) = tokio::io::split(client);
    let join = HeadlessBot::join(Box::new(read), Box::new(write), 0, "EmbeddedBot");
    tokio::pin!(join);
    tokio::select! {
        result = &mut connection => result.map_err(|err| err.to_string())?,
        result = &mut join => {
            // Keep draining spawn packets until the hook closes the connection.
            if let Ok(mut bot) = result {
                let drain = async { while bot.next_packet().await.is_ok() {} };
                tokio::pin!(drain);
                tokio::select! {
                    result = &mut connection => result.map_err(|err| err.to_string())?,
                    () = &mut drain => connection.await.map_err(|err| err.to_string())?,
                }
            } else {
                connection.await.map_err(|err| err.to_string())?;
            }
        }
    }
    Ok(())
}

async fn wait_until_loaded(
    bot: &mut HeadlessBot,
    player: &pumpkin_core::entity::player::Player,
) -> Result<(), String> {
    // Keep draining spawn packets while the server processes SPlayerLoaded.
    let loaded = async {
        while !player
            .client_loaded
            .load(std::sync::atomic::Ordering::Acquire)
        {
            tokio::task::yield_now().await;
        }
    };
    tokio::pin!(loaded);
    loop {
        tokio::select! {
            () = &mut loaded => return Ok(()),
            packet = bot.next_packet() => { packet?; }
        }
    }
}

pub async fn run_embedded_stop_test(summary_lines: &mut Vec<String>) -> Result<(), String> {
    let test_start = Instant::now();
    let temp_dir = tempfile::tempdir()
        .map_err(|err| format!("Failed to create embedded world directory: {err}"))?;
    let (basic_config, mut advanced_config) = harness::test_configs(&temp_dir);
    advanced_config.networking.java.enabled = false;
    advanced_config.player_data.save_player_data = true;
    advanced_config.advancement.enabled = true;
    advanced_config.advancement.save_advancements = true;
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

    let session = Box::pin(async {
        let id = interrupt_first_join(&server).await?;
        let players = server.basic_config.get_world_path().join("players");
        let path = players.join("data").join(format!("{id}.dat"));
        let advancements = players.join("advancements").join(format!("{id}.json"));
        if path.exists() || advancements.exists() {
            return Err("Interrupted join saved player data or advancements".to_string());
        }
        Box::pin(disconnect_from_join_hook(&server)).await?;
        if !path.exists() || !advancements.exists() {
            return Err("Disconnect from a completed join hook did not save player data".into());
        }

        let (client, connection) = connect(&server, 3);
        let (client_read, client_write) = tokio::io::split(client);
        let mut bot = HeadlessBot::join(
            Box::new(client_read),
            Box::new(client_write),
            0,
            "EmbeddedBot",
        )
        .await?;
        let player = server
            .get_player_by_uuid(id)
            .ok_or("EmbeddedBot did not rejoin with the same UUID")?;
        if player.get_experience_level() != JOIN_HOOK_XP_LEVEL {
            return Err("The next login did not restore the join hook reward".into());
        }
        wait_until_loaded(&mut bot, &player).await?;
        // Require fresh files from shutdown, not the earlier disconnect.
        for saved in [&path, &advancements] {
            tokio::fs::remove_file(saved).await.map_err(|err| {
                format!("Could not clear {} before shutdown: {err}", saved.display())
            })?;
        }
        Ok((bot, path, advancements, connection))
    });
    let ((), joined) = timeout(STOP_TIMEOUT * 2, async {
        tokio::join!(pumpkin_server.start(), async {
            let result = timeout(STOP_TIMEOUT, session).await;
            server.stop();
            result
        })
    })
    .await
    .map_err(|_| "Embedded server did not finish stopping".to_string())?;
    let (_bot, player_data, advancements, connection) =
        joined.map_err(|_| "Embedded login timed out")??;

    timeout(STOP_TIMEOUT, connection)
        .await
        .map_err(|_| "Embedded connection did not end after stop".to_string())?
        .map_err(|err| format!("Embedded connection task failed: {err}"))?;

    if STOP_INTERRUPT.is_cancelled() {
        return Err("Stopping the embedded server stopped the whole process".to_string());
    }

    if !advancements.exists() {
        return Err("Embedded server did not save advancements on shutdown".into());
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
