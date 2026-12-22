use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_data::{packet::CURRENT_MC_VERSION, translation};
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_protocol::{ConnectionState, RawPacket, java::packet_decoder::TCPNetworkDecoder};
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::ChunkData;
use rustc_hash::FxHashSet;
use tokio::io::DuplexStream;
use uuid::Uuid;

use super::*;
use crate::command::CommandSender;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::data::VanillaData;
use crate::entity::player::CustomScoreboard;
use crate::net::java::JavaClient;
use crate::net::java::pending::PendingConnection;
use crate::net::{ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig};
use crate::server::Server;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Ends a read of everything queued so far. No real packet has this id.
const MARKER: i32 = i32::MAX;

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

fn scoreboard(world: &World) -> MutexGuard<'_, Scoreboard> {
    world
        .scoreboard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs a command as the console from `world`, like `/execute in` does.
fn run(server: &Arc<Server>, world: &Arc<World>, input: &str) -> Result<i32, CommandSyntaxError> {
    let source = CommandSender::Console
        .into_source(server)
        .with_world(world.clone());
    server
        .command_dispatcher
        .load()
        .execute_input(input, &source)
}

fn objective(name: &str) -> ScoreboardObjective {
    ScoreboardObjective::new(
        name,
        TextComponent::text(name.to_string()),
        RenderType::Integer,
        None,
        "dummy",
    )
}

fn team(name: &str, players: &[&str]) -> Team {
    Team {
        name: name.to_string(),
        display_name: TextComponent::text(name.to_string()),
        options: 0,
        nametag_visibility: NameTagVisibility::Always,
        collision_rule: CollisionRule::Always,
        color: NamedColor::White,
        player_prefix: TextComponent::empty(),
        player_suffix: TextComponent::empty(),
        players: players.iter().map(ToString::to_string).collect(),
    }
}

/// A Java player `player<id>` that joined a world, and what its client receives.
struct Client {
    player: Arc<Player>,
    packets: TCPNetworkDecoder<DuplexStream>,
}

impl Client {
    fn join(server: &Arc<Server>, world: &Arc<World>, id: u8) -> Result<Self, String> {
        let client = Self::admit(server, world, id)?;
        server.initialize_scoreboard(&client.player);
        Ok(client)
    }

    fn admit(server: &Arc<Server>, world: &Arc<World>, id: u8) -> Result<Self, String> {
        let (transport, peer) = tokio::io::duplex(1 << 16);
        let (read, write) = tokio::io::split(transport);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            id.into(),
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(server),
        );
        let profile = GameProfile {
            id: Uuid::from_u128(id.into()),
            name: format!("player{id}"),
            properties: arc_swap::ArcSwap::default(),
            profile_actions: None,
        };
        let mut client =
            JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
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
        Ok(Self {
            player,
            packets: TCPNetworkDecoder::new(peer),
        })
    }

    /// The packets queued for the client since the last call.
    async fn received(&mut self) -> Result<Vec<RawPacket>, Box<dyn std::error::Error>> {
        let java = self.player.client.java().ok_or("a Java client")?;
        assert!(java.try_enqueue_raw_packet_direct(MARKER, &[]));
        java.flush_channel();
        let mut packets = Vec::new();
        loop {
            let next = self.packets.get_raw_packet();
            let packet = tokio::time::timeout(Duration::from_secs(10), next).await??;
            if packet.id == MARKER {
                return Ok(packets);
            }
            packets.push(packet);
        }
    }

    /// The teams the client was told about since the last call: the name and the method.
    async fn team_changes(&mut self) -> Result<Vec<(String, u8)>, Box<dyn std::error::Error>> {
        let mut changes = Vec::new();
        for packet in self.received().await? {
            if packet.id == CSetPlayerTeam::to_id(CURRENT_MC_VERSION) {
                let mut payload = &packet.payload[..];
                changes.push((payload.get_str()?.into(), payload.get_u8()?));
            }
        }
        Ok(changes)
    }
}

/// The objectives and teams a vanilla client holds, from the packets it got. A second
/// objective of a name makes the client throw and disconnect, and it drops a change to an
/// objective or a team it does not know.
#[derive(Default)]
struct ClientScoreboard {
    objectives: FxHashSet<String>,
    teams: FxHashSet<String>,
}

impl ClientScoreboard {
    fn apply(&mut self, packets: &[RawPacket]) -> TestResult {
        const ADD_OBJECTIVE: u8 = Mode::Add as u8;
        const REMOVE_OBJECTIVE: u8 = Mode::Remove as u8;
        const CREATE_TEAM: u8 = TeamMethod::Create as u8;
        const REMOVE_TEAM: u8 = TeamMethod::Remove as u8;
        for packet in packets {
            let mut payload = &packet.payload[..];
            let conflict = if packet.id == CUpdateObjectives::to_id(CURRENT_MC_VERSION) {
                let name = payload.get_str()?.into_string();
                match payload.get_u8()? {
                    ADD_OBJECTIVE => !self.objectives.insert(name.clone()),
                    REMOVE_OBJECTIVE => !self.objectives.remove(&name),
                    _ => !self.objectives.contains(&name),
                }
                .then(|| format!("objective {name}"))
            } else if packet.id == CSetPlayerTeam::to_id(CURRENT_MC_VERSION) {
                let name = payload.get_str()?.into_string();
                match payload.get_u8()? {
                    CREATE_TEAM => !self.teams.insert(name.clone()),
                    REMOVE_TEAM => !self.teams.remove(&name),
                    _ => !self.teams.contains(&name),
                }
                .then(|| format!("team {name}"))
            } else if packet.id == CUpdateScore::to_id(CURRENT_MC_VERSION) {
                payload.get_str()?;
                let name = payload.get_str()?.into_string();
                (!self.objectives.contains(&name)).then(|| format!("score of objective {name}"))
            } else {
                None
            };
            if let Some(conflict) = conflict {
                return Err(format!("the client does not fit a packet for {conflict}").into());
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn scoreboard_snapshot_precedes_live_updates_during_login() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let mut client = Client::admit(&server, overworld, 1)?;

    scoreboard(nether).add_team(nether, team("red", &[]));
    assert!(client.team_changes().await?.is_empty());

    server.initialize_scoreboard(&client.player);
    scoreboard(nether).add_player_to_team(nether, "red", "player1".to_string());
    assert_eq!(
        client.team_changes().await?,
        [
            ("red".to_string(), TeamMethod::Create as u8),
            ("red".to_string(), TeamMethod::AddPlayers as u8),
        ]
    );
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_team_made_in_the_overworld_holds_its_player_in_the_nether() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let traveller = Client::join(&server, overworld, 1)?;
    let mut watcher = Client::join(&server, nether, 2)?;
    watcher.team_changes().await?;

    for input in [
        "team add red",
        "team modify red color red",
        "team join red player1",
    ] {
        run(&server, overworld, input).map_err(|error| error.message.get_text())?;
    }
    // A player in the nether learns the team too, so it shows player1 in red.
    let red = |method: TeamMethod| ("red".to_string(), method as u8);
    assert_eq!(
        watcher.team_changes().await?,
        [
            red(TeamMethod::Create),
            red(TeamMethod::Update),
            red(TeamMethod::AddPlayers),
        ]
    );

    travel_to_nether(&traveller.player, nether).await;
    let team = traveller
        .player
        .get_team()
        .ok_or("player1 has no team in the nether")?;
    assert_eq!((team.name.as_str(), team.color), ("red", NamedColor::Red));
    shutdown(&server).await;
    Ok(())
}

async fn travel_to_nether(player: &Arc<Player>, nether: &Arc<World>) {
    let position = Vector3::new(0.5, 100.0, 0.5);
    let chunk = BlockPos::floored_v(position).chunk_position();
    nether
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    player
        .teleport_world(nether.clone(), position, None, None)
        .await;
    assert!(Arc::ptr_eq(&player.world(), nether));
}

#[tokio::test]
async fn packets_after_a_change_of_world_fit_what_the_client_holds() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let mut traveller = Client::join(&server, overworld, 1)?;
    scoreboard(overworld).add_objective(overworld, objective("kills"));
    scoreboard(overworld).add_team(overworld, team("red", &["player1"]));
    scoreboard(nether).add_team(nether, team("blue", &[]));
    let mut client = ClientScoreboard::default();
    client.apply(&traveller.received().await?)?;

    travel_to_nether(&traveller.player, nether).await;
    // As in vanilla, a change of world sends no scoreboard packet.
    let ids = [
        CUpdateObjectives::to_id(CURRENT_MC_VERSION),
        CDisplayObjective::to_id(CURRENT_MC_VERSION),
        CUpdateScore::to_id(CURRENT_MC_VERSION),
        CResetScore::to_id(CURRENT_MC_VERSION),
        CSetPlayerTeam::to_id(CURRENT_MC_VERSION),
    ];
    let on_change = traveller.received().await?;
    assert!(!on_change.iter().any(|packet| ids.contains(&packet.id)));

    scoreboard(nether).add_objective(nether, objective("kills"));
    scoreboard(nether).add_player_to_team(nether, "blue", "player1".to_string());
    scoreboard(nether).set_score_value(nether, "player1", "kills", 3);
    client.apply(&traveller.received().await?)?;
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_player_between_two_worlds_gets_the_scoreboard_packets() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let mut traveller = Client::join(&server, overworld, 1)?;
    // A change of world takes the player out of the old world's list first. A respawn in
    // another dimension unloads the old chunks before the new world's list has the player.
    let player = &traveller.player;
    overworld
        .remove_player(player, false)
        .await
        .ok_or("player1 is not in the overworld")?;
    scoreboard(nether).add_team(nether, team("red", &[]));
    let created = ("red".to_string(), TeamMethod::Create as u8);
    assert_eq!(traveller.team_changes().await?, [created]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn scoreboard_displays_a_staged_java_slot_after_the_objective_exists() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let mut client = Client::admit(&server, world, 1)?;
    if let Some(CustomScoreboard::Java(board)) =
        client.player.lock_or_create_java_scoreboard().as_mut()
    {
        board.set_display_objective(
            client.player.as_ref(),
            ScoreboardDisplaySlot::Sidebar,
            Some("kills"),
        );
    }
    server.initialize_scoreboard(&client.player);
    assert!(client.received().await?.is_empty());

    if let Some(CustomScoreboard::Java(board)) =
        client.player.lock_or_create_java_scoreboard().as_mut()
    {
        board.add_objective(client.player.as_ref(), objective("kills"));
    }
    let packets = client.received().await?;
    let [objective, display] = packets.as_slice() else {
        return Err("expected objective creation followed by the sidebar assignment".into());
    };
    assert_eq!(objective.id, CUpdateObjectives::to_id(CURRENT_MC_VERSION));
    assert_eq!(display.id, CDisplayObjective::to_id(CURRENT_MC_VERSION));
    let mut payload = display.payload.as_ref();
    assert_eq!(
        payload.get_var_int()?.0,
        ScoreboardDisplaySlot::Sidebar as i32
    );
    assert_eq!(payload.get_str()?.as_ref(), "kills");
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_plugin_scoreboard_is_isolated_from_shared_updates() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let mut private = Client::join(&server, overworld, 1)?;
    let mut shared = Client::join(&server, overworld, 2)?;
    run(&server, overworld, "scoreboard objectives add deaths dummy")
        .map_err(|error| error.message.get_text())?;
    let mut private_state = ClientScoreboard::default();
    private_state.apply(&private.received().await?)?;
    assert!(private_state.objectives.contains("deaths"));

    match private.player.lock_or_create_java_scoreboard().as_mut() {
        Some(CustomScoreboard::Java(board)) => {
            board.add_objective(private.player.as_ref(), objective("kills"));
            board.add_team(private.player.as_ref(), team("red", &[]));
        }
        _ => return Err("a plugin Java scoreboard".into()),
    }
    private_state.apply(&private.received().await?)?;
    assert!(!private_state.objectives.contains("deaths"));
    assert!(private_state.objectives.contains("kills"));
    assert!(private_state.teams.contains("red"));

    for input in [
        "execute in minecraft:the_nether run scoreboard objectives add kills dummy",
        "execute in minecraft:the_nether run scoreboard players set Steve kills 5",
        "execute in minecraft:the_nether run team add red",
    ] {
        run(&server, overworld, input).map_err(|error| error.message.get_text())?;
    }

    let packets = private.received().await?;
    private_state.apply(&packets)?;
    assert!(
        !packets
            .iter()
            .any(|packet| packet.id == CUpdateScore::to_id(CURRENT_MC_VERSION))
    );
    let mut shared_state = ClientScoreboard::default();
    shared_state.apply(&shared.received().await?)?;
    assert!(shared_state.objectives.contains("kills"));
    assert!(shared_state.teams.contains("red"));

    private.player.reset_scoreboard();
    private_state.apply(&private.received().await?)?;
    assert_eq!(private_state.objectives, shared_state.objectives);
    assert_eq!(private_state.teams, shared_state.teams);

    run(&server, overworld, "scoreboard objectives remove kills")
        .map_err(|error| error.message.get_text())?;
    private_state.apply(&private.received().await?)?;
    assert!(!private_state.objectives.contains("kills"));
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn an_objective_of_another_world_cannot_be_added_again() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let add = "scoreboard objectives add kills dummy";
    run(&server, overworld, add).map_err(|error| error.message.get_text())?;
    let Err(error) = run(&server, nether, add) else {
        return Err("the nether added a second objective kills".into());
    };
    assert_eq!(
        serde_json::to_value(error.message)?["translate"],
        translation::java::COMMANDS_SCOREBOARD_OBJECTIVES_ADD_DUPLICATE
    );
    shutdown(&server).await;
    Ok(())
}
