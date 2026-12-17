use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_protocol::ConnectionState;
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use tokio::io::DuplexStream;
use uuid::Uuid;

use super::Server;
use crate::data::VanillaData;
use crate::entity::player::Player;
use crate::net::java::JavaClient;
use crate::net::java::pending::PendingConnection;
use crate::net::{ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig};
use crate::world::World;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A server with an overworld and a nether.
async fn server(folder: &tempfile::TempDir) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    let basic = BasicConfiguration {
        default_level_name: folder.path().to_string_lossy().into_owned(),
        allow_end: false,
        ..Default::default()
    };
    let mut advanced = AdvancedConfiguration::default();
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

async fn shutdown(server: &Server) {
    for world in server.worlds.load().iter() {
        world.level.shutdown().await;
    }
}

/// A Java player `player1` admitted to `world`, and what its client would read.
fn join(server: &Arc<Server>, world: &Arc<World>) -> Result<(Arc<Player>, DuplexStream), String> {
    let (transport, peer) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(transport);
    let pending = PendingConnection::from_transport(
        Box::new(read),
        Box::new(write),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        1,
        PacketRateLimiter::new(false, 0.0, 0.0),
        Arc::downgrade(server),
    );
    let profile = GameProfile {
        id: Uuid::from_u128(1),
        name: "player1".to_string(),
        properties: arc_swap::ArcSwap::default(),
        profile_actions: None,
    };
    let mut client = JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
    client.connection_state.store(ConnectionState::Play);
    client.start_outgoing_packet_task();
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Java(client)),
        profile,
        PlayerConfig::default(),
        world,
        GameMode::Survival,
    ));
    if !server.admit_player(world, &player) {
        return Err("the server did not admit the player".to_string());
    }
    Ok((player, peer))
}

#[tokio::test]
async fn lookups_find_a_player_taken_out_of_its_world_for_a_change_of_world() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, _nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let (player, _peer) = join(&server, overworld)?;
    // teleport_world and a respawn in another dimension take the player out of the old
    // world's list before the new world's list has it.
    overworld
        .remove_player(&player, false)
        .await
        .ok_or("player1 is not in the overworld")?;

    let id = player.gameprofile.id;
    let mut lost = Vec::new();
    if server.get_player_by_uuid(id).is_none() {
        lost.push("get_player_by_uuid");
    }
    if server.get_player_by_name("player1").is_none() {
        lost.push("get_player_by_name");
    }
    if server.get_all_players().is_empty() {
        lost.push("get_all_players");
    }
    if server.get_player_count() != 1 {
        lost.push("get_player_count");
    }
    assert!(
        lost.is_empty(),
        "a player in transit is not found by {lost:?}"
    );
    shutdown(&server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lookups_keep_finding_a_player_changing_worlds() -> TestResult {
    const CHANGES: usize = 20;
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let (player, mut peer) = join(&server, overworld)?;
    tokio::spawn(async move { tokio::io::copy(&mut peer, &mut tokio::io::sink()).await });

    let done = Arc::new(AtomicBool::new(false));
    let lookups = Arc::new(AtomicUsize::new(0));
    let lost = Arc::new(AtomicUsize::new(0));
    let samplers: Vec<_> = (0..2)
        .map(|_| {
            let (server, done, lookups, lost) =
                (server.clone(), done.clone(), lookups.clone(), lost.clone());
            let id = player.gameprofile.id;
            tokio::spawn(async move {
                while !done.load(Ordering::Acquire) {
                    lookups.fetch_add(1, Ordering::Relaxed);
                    if server.get_player_by_uuid(id).is_none() {
                        lost.fetch_add(1, Ordering::Relaxed);
                    }
                    tokio::task::yield_now().await;
                }
            })
        })
        .collect();

    let position = Vector3::new(0.5, 100.0, 0.5);
    for change in 0..CHANGES {
        let destination = if change % 2 == 0 { nether } else { overworld };
        player
            .teleport_world(destination.clone(), position, None, None)
            .await;
    }
    done.store(true, Ordering::Release);
    for sampler in samplers {
        sampler.await?;
    }
    shutdown(&server).await;

    let (lookups, lost) = (
        lookups.load(Ordering::Relaxed),
        lost.load(Ordering::Relaxed),
    );
    assert_eq!(
        lost, 0,
        "{lost} of {lookups} lookups lost a player changing worlds {CHANGES} times"
    );
    Ok(())
}

#[tokio::test]
async fn a_late_admission_of_a_disconnecting_player_is_rejected() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let (player, _peer) = join(&server, overworld)?;
    let id = player.gameprofile.id;

    // A disconnect starts, then a late publish (a teleport confirmation or a plugin
    // republish) reaches admission: it must not put the player back into a world.
    player
        .disconnecting_simulated
        .store(true, Ordering::Release);
    overworld
        .remove_player(&player, false)
        .await
        .ok_or("player1 is not in the overworld")?;

    assert!(
        !server.admit_player(nether, &player),
        "a disconnecting player was admitted into a world"
    );
    assert!(
        nether.get_player_by_uuid(id).is_none(),
        "a disconnecting player was listed in a world"
    );
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_player_leaving_during_a_change_of_world_is_in_no_world() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let (player, _peer) = join(&server, overworld)?;
    server.initialize_scoreboard(&player);

    // The steps of teleport_world up to `set_world`, which comes after the awaits that
    // unload the old world's chunks.
    overworld
        .remove_player(&player, false)
        .await
        .ok_or("player1 is not in the overworld")?;
    nether.players.rcu(|current_list| {
        let mut new_list = (**current_list).clone();
        new_list.push(player.clone());
        new_list
    });

    player.remove().await;
    server.remove_player(&player);

    let id = player.gameprofile.id;
    let left_in: Vec<_> = server
        .worlds
        .load()
        .iter()
        .filter(|world| world.get_player_by_uuid(id).is_some())
        .map(|world| world.dimension.minecraft_name)
        .collect();
    assert!(
        left_in.is_empty(),
        "player1 left the server but is still in {left_in:?}"
    );
    assert!(!server.has_scoreboard_recipient(&player));
    shutdown(&server).await;
    Ok(())
}
