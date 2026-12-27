use std::io::Cursor;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_data::chat_type::ChatType;
use pumpkin_data::{packet::CURRENT_MC_VERSION, translation};
use pumpkin_nbt::{deserializer::NbtReadHelperJava, tag::NbtTag};
use pumpkin_protocol::java::client::play::{
    CCommandSuggestions, CDisguisedChatMessage, CSystemChatMessage,
};
use pumpkin_protocol::java::server::play::SCommandSuggestion;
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
use crate::command::argument_types::score_holder::ResolvedScoreHolder;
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
        crate::world::scoreboard::ObjectiveCriterion::Dummy,
    )
}

fn team(name: &str, players: &[&str]) -> Team {
    Team {
        name: name.to_string(),
        display_name: TextComponent::text(name.to_string()),
        options: 0,
        nametag_visibility: NameTagVisibility::Always,
        collision_rule: CollisionRule::Always,
        color: None,
        death_message_visibility: NameTagVisibility::Always,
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
    assert_eq!(
        (team.name.as_str(), team.color),
        ("red", Some(NamedColor::Red))
    );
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
async fn shared_java_objectives_follow_their_first_and_last_display_slot() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = worlds.as_slice() else {
        return Err("an overworld".into());
    };
    let mut client = Client::join(&server, world, 1)?;

    let run = |input: &str| run(&server, world, input).map_err(|error| error.message.get_text());
    assert_eq!(run("scoreboard objectives add points dummy")?, 1);
    assert_eq!(run("scoreboard objectives add hidden dummy")?, 2);
    run("scoreboard players set Alice points 7")?;
    run("scoreboard players display name Alice points Points")?;
    run("scoreboard players display numberformat Alice points blank")?;
    assert!(client.received().await?.is_empty());

    run("scoreboard objectives setdisplay sidebar points")?;
    let packets = client.received().await?;
    assert_eq!(
        packets.iter().map(|packet| packet.id).collect::<Vec<_>>(),
        [
            CUpdateObjectives::to_id(CURRENT_MC_VERSION),
            CDisplayObjective::to_id(CURRENT_MC_VERSION),
            CUpdateScore::to_id(CURRENT_MC_VERSION),
        ]
    );
    let mut state = ClientScoreboard::default();
    state.apply(&packets)?;

    run("scoreboard objectives setdisplay list points")?;
    run("scoreboard objectives setdisplay sidebar")?;
    state.apply(&client.received().await?)?;
    assert!(state.objectives.contains("points"));

    run("scoreboard objectives setdisplay list")?;
    let packets = client.received().await?;
    assert_eq!(packets.len(), 1);
    state.apply(&packets)?;
    assert!(state.objectives.is_empty());
    assert_eq!(run("scoreboard objectives remove hidden")?, 1);
    assert!(client.received().await?.is_empty());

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
    for input in [
        "scoreboard objectives add deaths dummy",
        "scoreboard objectives setdisplay sidebar deaths",
    ] {
        run(&server, overworld, input).map_err(|error| error.message.get_text())?;
    }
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
        "execute in minecraft:the_nether run scoreboard objectives setdisplay list kills",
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

#[tokio::test]
async fn unchanged_trigger_scores_keep_their_lock_without_resending() -> TestResult {
    use crate::entity::EntityBase;

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let mut client = Client::join(&server, world, 1)?;
    for input in [
        "scoreboard objectives add enabled trigger",
        "scoreboard objectives add other trigger",
        "scoreboard objectives add dummy dummy",
        "scoreboard objectives setdisplay sidebar enabled",
        "scoreboard players enable player1 enabled",
    ] {
        run(&server, world, input).map_err(|error| error.message.get_text())?;
    }
    client.received().await?;
    let source = client.player.get_command_source(&server).with_silent();
    let dispatcher = server.command_dispatcher.load();
    let suggestions = dispatcher.suggest("trigger ", &source);
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].suggestion, "enabled");
    assert_eq!(
        dispatcher
            .execute_input("trigger enabled set 0", &source)
            .map_err(|error| error.message.get_text())?,
        0
    );
    assert!(
        scoreboard(world)
            .get_score("player1", "enabled")
            .is_some_and(|score| score.locked)
    );
    assert!(dispatcher.suggest("trigger ", &source).is_empty());
    let missing = dispatcher
        .execute_input("trigger missing", &source)
        .err()
        .ok_or("unknown trigger accepted")?;
    assert!(missing.is(&crate::command::argument_types::objective::OBJECTIVE_NOT_FOUND_ERROR));
    assert!(
        client
            .received()
            .await?
            .iter()
            .all(|packet| packet.id != CUpdateScore::to_id(CURRENT_MC_VERSION))
    );

    run(&server, world, "team add red").map_err(|error| error.message.get_text())?;
    run(&server, world, "team modify red prefix '['").map_err(|error| error.message.get_text())?;
    run(&server, world, "team modify red suffix ']'").map_err(|error| error.message.get_text())?;
    run(&server, world, "team modify red color red").map_err(|error| error.message.get_text())?;
    run(&server, world, "team join red player1").map_err(|error| error.message.get_text())?;
    assert_eq!(client.player.get_display_name().get_text(), "[player1]");
    assert_eq!(client.player.get_name().get_text(), "player1");

    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn save_all_waits_for_the_shared_scoreboard_file() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    run(&server, &world, "scoreboard objectives add points dummy")
        .map_err(|error| error.message.get_text())?;
    run(&server, &world, "scoreboard players set Player points 12")
        .map_err(|error| error.message.get_text())?;

    server.save_all().await?;
    assert_eq!(
        Scoreboard::load(folder.path())?.get_score_value("Player", "points"),
        Some(12)
    );
    shutdown(&server).await;
    Ok(())
}

impl Client {
    /// The holder and value of each score update since the last call.
    async fn score_updates(&mut self) -> Result<Vec<(String, i32)>, Box<dyn std::error::Error>> {
        let mut updates = Vec::new();
        for packet in self.received().await? {
            if packet.id == CUpdateScore::to_id(CURRENT_MC_VERSION) {
                let mut payload = &packet.payload[..];
                let holder = payload.get_str()?.into_string();
                payload.get_str()?;
                updates.push((holder, payload.get_var_int()?.0));
            }
        }
        Ok(updates)
    }

    /// The holder and objective of each score reset since the last call.
    async fn score_resets(
        &mut self,
    ) -> Result<Vec<(String, Option<String>)>, Box<dyn std::error::Error>> {
        let mut resets = Vec::new();
        for packet in self.received().await? {
            if packet.id == CResetScore::to_id(CURRENT_MC_VERSION) {
                let mut payload = &packet.payload[..];
                let holder = payload.get_str()?.into_string();
                let objective = if payload.get_bool()? {
                    Some(payload.get_str()?.into_string())
                } else {
                    None
                };
                resets.push((holder, objective));
            }
        }
        Ok(resets)
    }

    /// The system messages since the last call.
    async fn messages(&mut self) -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error>> {
        self.received()
            .await?
            .iter()
            .filter(|packet| packet.id == CSystemChatMessage::to_id(CURRENT_MC_VERSION))
            .map(|packet| text(&mut Cursor::new(&packet.payload[..])))
            .collect()
    }
}

/// Reads a text component as JSON, so a comparison does not depend on the order of its fields.
fn text(payload: &mut Cursor<&[u8]>) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    fn json(tag: &NbtTag) -> serde_json::Value {
        match tag {
            NbtTag::String(text) => text.to_string().into(),
            NbtTag::List(list) => list.iter().map(json).collect(),
            // A list of mixed tags wraps the ones that are not compounds.
            NbtTag::Compound(compound) => compound.child_tags.get("").map_or_else(
                || {
                    let tags = compound.child_tags.iter();
                    tags.map(|(name, value)| (name.to_string(), json(value)))
                        .collect()
                },
                json,
            ),
            _ => serde_json::Value::Null,
        }
    }
    let mut reader = NbtReadHelperJava::new(payload);
    Ok(json(&NbtTag::deserialize(&mut reader)?))
}

#[tokio::test]
async fn team_commands_return_the_vanilla_results() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let run = |input: &str| run(&server, world, input).map_err(|error| error.message.get_text());
    for (input, expected) in [
        ("team list", 0),
        ("team add red", 1),
        ("team add blue", 2),
        ("team list", 2),
        ("team list red", 0),
        ("team modify red color red", 0),
        ("team modify red color reset", 0),
        ("team modify red displayName Reds", 0),
        ("team modify red friendlyFire false", 0),
        ("team modify red seeFriendlyInvisibles false", 0),
        ("team modify red nametagVisibility never", 0),
        ("team modify red deathMessageVisibility never", 0),
        ("team modify red collisionRule never", 0),
        ("team modify red prefix R", 1),
        ("team modify red suffix R", 1),
        ("team join red Alice", 1),
        ("team join red Alice", 1),
        ("team join red Bob", 1),
        ("team join blue Carol", 1),
        ("team list red", 2),
        ("team leave Nobody", 0),
        ("team leave Carol", 1),
        ("team empty red", 2),
        ("team remove red", 1),
        ("team remove blue", 0),
    ] {
        assert_eq!(run(input)?, expected, "{input}");
    }

    run("scoreboard objectives add out dummy")?;
    run("execute store result score #add out run team add green")?;
    run("execute store result score #color out run team modify green color green")?;
    run("execute store success score #colored out run team modify green color red")?;
    assert_eq!(run("scoreboard players get #add out")?, 1);
    assert_eq!(run("scoreboard players get #color out")?, 0);
    assert_eq!(run("scoreboard players get #colored out")?, 1);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn joining_without_members_adds_the_executing_entity() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let _client = Client::join(&server, world, 1)?;
    run(&server, world, "team add red").map_err(|error| error.message.get_text())?;

    let error = run(&server, world, "team join red")
        .err()
        .ok_or("the console joined a team")?;
    assert_eq!(
        serde_json::to_value(error.message)?["translate"],
        translation::java::PERMISSIONS_REQUIRES_ENTITY
    );
    assert!(scoreboard(world).get_teams()["red"].players.is_empty());

    run(&server, world, "execute as player1 run team join red")
        .map_err(|error| error.message.get_text())?;
    assert_eq!(scoreboard(world).get_teams()["red"].players, ["player1"]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn operations_send_new_zero_scores_only_when_they_are_written() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let mut client = Client::join(&server, world, 1)?;
    let run = |input: &str| run(&server, world, input);
    for input in [
        "scoreboard objectives add points dummy",
        "scoreboard objectives setdisplay sidebar points",
    ] {
        run(input).map_err(|error| error.message.get_text())?;
    }
    client.received().await?;

    // The source is only read, and the new target is sent although it stays at zero.
    run("scoreboard players operation target points += source points")
        .map_err(|error| error.message.get_text())?;
    assert_eq!(client.score_updates().await?, [("target".to_string(), 0)]);

    // A swap also writes its source, and the target is no longer new.
    run("scoreboard players operation target points >< other points")
        .map_err(|error| error.message.get_text())?;
    assert_eq!(client.score_updates().await?, [("other".to_string(), 0)]);

    // A division by zero fails before anything is written, but keeps the new scores.
    let error = run("scoreboard players operation left points /= right points")
        .err()
        .ok_or("divided by zero")?;
    assert_eq!(
        serde_json::to_value(error.message)?["translate"],
        translation::java::ARGUMENTS_OPERATION_DIV0
    );
    assert!(client.score_updates().await?.is_empty());
    for name in ["left", "right"] {
        assert_eq!(scoreboard(world).get_score_value(name, "points"), Some(0));
    }
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn swapping_with_a_read_only_source_fails_after_writing_the_target() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let run = |input: &str| run(&server, world, input);
    for input in [
        "scoreboard objectives add points dummy",
        "scoreboard objectives add hp health",
        "scoreboard players set Alice points 7",
    ] {
        run(input).map_err(|error| error.message.get_text())?;
    }
    scoreboard(world).set_score_value(world, "Bob", "hp", 20);

    let error = run("scoreboard players operation Alice points >< Bob hp")
        .err()
        .ok_or("a read-only score was written")?;
    let error = serde_json::to_value(error.message)?;
    assert_eq!(error["translate"], translation::java::COMMAND_FAILED);
    assert_eq!(
        error["hover_event"]["value"][0]["text"],
        "Cannot modify read-only score"
    );
    assert_eq!(
        scoreboard(world).get_score_value("Alice", "points"),
        Some(20)
    );
    assert_eq!(scoreboard(world).get_score_value("Bob", "hp"), Some(20));

    // Reading the same objective is allowed.
    let result = run("scoreboard players operation Alice points += Bob hp")
        .map_err(|error| error.message.get_text())?;
    assert_eq!(result, 40);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn holders_outlive_their_objectives_until_they_are_reset() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let mut client = Client::join(&server, world, 1)?;
    let run = |input: &str| run(&server, world, input).map_err(|error| error.message.get_text());
    run("scoreboard objectives add gone dummy")?;
    run("scoreboard objectives add shown dummy")?;
    run("scoreboard objectives add hidden dummy")?;
    run("scoreboard objectives setdisplay sidebar shown")?;
    run("scoreboard players set Alice gone 1")?;
    run("scoreboard players set Bob gone 1")?;
    run("scoreboard objectives remove gone")?;
    assert_eq!(run("scoreboard players list")?, 2);
    assert_eq!(run("scoreboard players list Alice")?, 0);
    assert_eq!(run("scoreboard players set * shown 3")?, 6);
    assert_eq!(run("scoreboard players set * hidden 1")?, 2);
    client.received().await?;

    let reset = |holder: &str, objective: Option<&str>| {
        (holder.to_string(), objective.map(ToString::to_string))
    };
    run("scoreboard players reset Alice hidden")?;
    assert!(client.score_resets().await?.is_empty());
    run("scoreboard players reset Alice shown")?;
    assert_eq!(client.score_resets().await?, [reset("Alice", None)]);
    run("scoreboard players reset Bob shown")?;
    assert_eq!(client.score_resets().await?, [reset("Bob", Some("shown"))]);
    assert_eq!(run("scoreboard players list")?, 1);

    // Resetting any objective drops a holder without scores.
    run("scoreboard objectives remove hidden")?;
    assert_eq!(run("scoreboard players list")?, 1);
    run("scoreboard players reset Bob shown")?;
    assert_eq!(client.score_resets().await?, [reset("Bob", None)]);
    assert_eq!(run("scoreboard players list")?, 0);
    run("scoreboard players reset Bob")?;
    assert!(client.score_resets().await?.is_empty());
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn enable_suggests_triggers_locked_for_any_target() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let suggestions = |targets: &str| {
        let source = CommandSender::Console
            .into_source(&server)
            .with_world(world.clone());
        let mut names: Vec<_> = server
            .command_dispatcher
            .load()
            .suggest(&format!("scoreboard players enable {targets} "), &source)
            .into_iter()
            .map(|suggestion| suggestion.suggestion)
            .collect();
        names.sort_unstable();
        names
    };
    for input in [
        "scoreboard objectives add first trigger",
        "scoreboard objectives add second trigger",
        "scoreboard objectives add points dummy",
        "scoreboard players enable Alice first",
        "scoreboard players set Alice second 1",
        "scoreboard players set Bob points 1",
    ] {
        run(&server, world, input).map_err(|error| error.message.get_text())?;
    }
    assert_eq!(suggestions("Alice"), ["second"]);
    assert_eq!(suggestions("Bob"), ["first", "second"]);
    assert_eq!(suggestions("*"), ["first", "second"]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn feedback_shows_formatted_names() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let mut client = Client::join(&server, world, 1)?;
    for input in [
        "scoreboard objectives add points dummy Points",
        "scoreboard players set Bob points 1",
        "team add red Reds",
        "team modify red color red",
    ] {
        run(&server, world, input).map_err(|error| error.message.get_text())?;
    }
    client
        .player
        .permission_lvl
        .store(pumpkin_util::PermissionLvl::Four);
    let source = client.player.get_command_source(&server);
    client.received().await?;

    let bracketed = |name: &str, text: &str| {
        serde_json::json!({
            "translate": "chat.square_brackets",
            "with": [{
                "text": text,
                "insertion": name,
                "hover_event": {"action": "show_text", "value": name}
            }]
        })
    };
    let mut points = bracketed("points", "Points");
    points["with"][0]
        .as_object_mut()
        .ok_or("a component")?
        .remove("insertion");
    let mut reds = bracketed("red", "Reds");
    reds["color"] = "red".into();
    for (input, key, arguments) in [
        (
            "scoreboard players set Alice points 2",
            "commands.scoreboard.players.set.success.single",
            serde_json::json!([points, "Alice", "2"]),
        ),
        (
            "scoreboard players get Alice points",
            "commands.scoreboard.players.get.success",
            serde_json::json!(["Alice", "2", points]),
        ),
        (
            "team join red Alice",
            "commands.team.join.success.single",
            serde_json::json!(["Alice", reds]),
        ),
        (
            "team modify red collisionRule never",
            "commands.team.option.collisionRule.success",
            serde_json::json!([reds, {"translate": "team.collision.never"}]),
        ),
        (
            "team modify red nametagVisibility never",
            "commands.team.option.nametagVisibility.success",
            serde_json::json!([reds, {"translate": "team.visibility.never"}]),
        ),
        (
            "team modify red prefix R",
            "commands.team.option.prefix.success",
            serde_json::json!(["R"]),
        ),
        (
            "team leave *",
            "commands.team.leave.success.single",
            serde_json::json!(["Alice"]),
        ),
        (
            "team leave Bob",
            "commands.team.leave.success.multiple",
            serde_json::json!(["0"]),
        ),
    ] {
        server
            .command_dispatcher
            .load()
            .execute_input(input, &source)
            .map_err(|error| error.message.get_text())?;
        assert_eq!(
            client.messages().await?,
            [serde_json::json!({"translate": key, "with": arguments})],
            "{input}"
        );
    }
    check_stored_team_name(&server, world, &client)?;
    shutdown(&server).await;
    Ok(())
}

fn check_stored_team_name(server: &Arc<Server>, world: &World, client: &Client) -> TestResult {
    let source = client.player.get_command_source(server);
    for input in [
        "scoreboard objectives modify points displayautoupdate true",
        "execute store result score @s points run team join red",
    ] {
        server
            .command_dispatcher
            .load()
            .execute_input(input, &source)
            .map_err(|error| error.message.get_text())?;
    }
    let display = client.player.get_display_name();
    assert_eq!(
        scoreboard(world)
            .get_score("player1", "points")
            .and_then(|score| score.display_name.clone()),
        Some(display.clone())
    );
    let formatted = serde_json::to_value(display)?;
    assert_eq!(formatted["color"], "red");
    assert_eq!(
        formatted["hover_event"]["name"],
        serde_json::json!([{"text": "player1"}])
    );
    let holder = ResolvedScoreHolder::entity(client.player.clone());
    let name = serde_json::to_value(holder.feedback_display_name())?;
    assert_eq!(name["hover_event"]["action"], "show_text");
    assert_eq!(name["hover_event"]["value"][0]["text"], "player1");
    Ok(())
}

#[tokio::test]
async fn team_messages_reach_members_in_every_world() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let mut sender = Client::join(&server, overworld, 1)?;
    let mut member = Client::join(&server, nether, 2)?;
    let mut outsider = Client::join(&server, overworld, 3)?;
    let run = |input: &str| run(&server, overworld, input);
    for input in [
        "team add red",
        "team join red player1",
        "team join red player2",
    ] {
        run(input).map_err(|error| error.message.get_text())?;
    }
    // Teams on a plugin scoreboard only style nametags, so they must not choose who gets the message.
    match sender.player.lock_or_create_java_scoreboard().as_mut() {
        Some(CustomScoreboard::Java(board)) => {
            board.add_team(
                sender.player.as_ref(),
                team("nametags", &["player1", "player3"]),
            );
        }
        _ => return Err("a plugin Java scoreboard".into()),
    }
    assert_eq!(
        run("execute if entity @a[team=red]").map_err(|error| error.message.get_text())?,
        2
    );
    for client in [&mut sender, &mut member, &mut outsider] {
        client.received().await?;
    }

    let teammsg = |player: &Arc<Player>, message: &str| {
        server.command_dispatcher.load().execute_input(
            &format!("teammsg {message}"),
            &player.get_command_source(&server),
        )
    };
    let received = teammsg(&sender.player, "hi").map_err(|error| error.message.get_text())?;
    assert_eq!(received, 2);
    // A client looks up the decoration by its registry id plus one.
    let team_message = |chat_type: ChatType, packet: &RawPacket| -> TestResult {
        assert_eq!(packet.id, CDisguisedChatMessage::to_id(CURRENT_MC_VERSION));
        let mut payload = Cursor::new(&packet.payload[..]);
        assert_eq!(text(&mut payload)?, "hi");
        assert_eq!(payload.get_var_int()?.0, chat_type.id() as i32 + 1);
        assert!(text(&mut payload)?.to_string().contains("player1"));
        assert!(payload.get_bool()?);
        assert_eq!(
            text(&mut payload)?,
            serde_json::json!({
                "translate": "chat.square_brackets",
                "with": [{
                    "text": "red",
                    "insertion": "red",
                    "hover_event": {"action": "show_text", "value": "red"}
                }],
                "hover_event": {
                    "action": "show_text",
                    "value": {"translate": "chat.type.team.hover"}
                },
                "click_event": {"action": "suggest_command", "command": "/teammsg "}
            })
        );
        Ok(())
    };
    for (client, chat_type) in [
        (&mut sender, ChatType::TeamMsgCommandOutgoing),
        (&mut member, ChatType::TeamMsgCommandIncoming),
    ] {
        let packets = client.received().await?;
        assert_eq!(packets.len(), 1);
        team_message(chat_type, &packets[0])?;
    }
    assert!(outsider.received().await?.is_empty());
    assert!(teammsg(&outsider.player, "hi").is_err());

    // Selectors are resolved for operators only, and an unknown one stays as typed.
    for (level, resolved) in [
        (pumpkin_util::PermissionLvl::Zero, false),
        (pumpkin_util::PermissionLvl::Four, true),
    ] {
        sender.player.permission_lvl.store(level);
        teammsg(&sender.player, "hi @s and @x").map_err(|error| error.message.get_text())?;
        let packets = member.received().await?;
        let message = text(&mut Cursor::new(&packets[0].payload[..]))?;
        if resolved {
            assert_eq!(message["text"], "hi ");
            assert!(message["extra"][0].to_string().contains("player1"));
            assert_eq!(message["extra"][1], " and @x");
        } else {
            assert_eq!(message, "hi @s and @x");
        }
    }
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_client_completes_score_holders_and_their_objectives() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let worlds = server.worlds.load();
    let [world, ..] = &worlds[..] else {
        return Err("an overworld".into());
    };
    let mut client = Client::join(&server, world, 1)?;
    client
        .player
        .permission_lvl
        .store(pumpkin_util::PermissionLvl::Four);
    run(&server, world, "scoreboard objectives add bonus trigger")
        .map_err(|error| error.message.get_text())?;
    client.received().await?;

    let chat = "/scoreboard players enable ";
    let block = "scoreboard players enable ";
    for (prefix, typed, completion, completed) in [
        (chat, "@", "@s", "@s"),
        (chat, "@s", "[", "@s["),
        (chat, "@e[ty", "type=", "@e[type="),
        (chat, "pla", "player1", "player1"),
        (chat, "@s ", "bonus", "@s bonus"),
        (chat, "player1 bo", "bonus", "player1 bonus"),
        (chat, "Café😀 bo", "bonus", "Café😀 bonus"),
        (block, "Café😀 bo", "bonus", "Café😀 bonus"),
    ] {
        let command = format!("{prefix}{typed}");
        let java = client.player.client.java().ok_or("a Java client")?;
        java.handle_command_suggestion(
            &client.player,
            &SCommandSuggestion {
                id: 7.into(),
                command: &command,
            },
            &server,
        );
        let packets = client.received().await?;
        let [packet] = packets.as_slice() else {
            return Err("expected one answer".into());
        };
        assert_eq!(packet.id, CCommandSuggestions::to_id(CURRENT_MC_VERSION));
        let mut payload = Cursor::new(&packet.payload[..]);
        assert_eq!(payload.get_var_int()?.0, 7);
        let start = payload.get_var_int()?.0 as usize;
        let length = payload.get_var_int()?.0 as usize;
        let mut matches = Vec::new();
        for _ in 0..payload.get_var_int()?.0 {
            matches.push(payload.get_str()?.into_string());
            if payload.get_bool()? {
                text(&mut payload)?;
            }
        }
        assert!(
            matches.iter().any(|text| text == completion),
            "{typed}: {matches:?}"
        );
        // The client replaces exactly the given range, in UTF-16 units, with the chosen completion.
        let mut result: Vec<u16> = command.encode_utf16().collect();
        result.splice(start..start + length, completion.encode_utf16());
        assert_eq!(String::from_utf16(&result)?, format!("{prefix}{completed}"));
    }
    shutdown(&server).await;
    Ok(())
}
