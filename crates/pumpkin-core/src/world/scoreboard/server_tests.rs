use std::net::{Ipv4Addr, SocketAddr};
use std::num::TryFromIntError;
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_data::{entity::EntityType, packet::CURRENT_MC_VERSION, translation};
use pumpkin_nbt::STRING_ID;
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_protocol::{ConnectionState, RawPacket, java::packet_decoder::TCPNetworkDecoder};
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use rustc_hash::FxHashSet;
use tokio::io::DuplexStream;
use uuid::Uuid;

use super::*;
use crate::command::CommandSender;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::data::VanillaData;
use crate::entity::passive::cow::CowEntity;
use crate::entity::{Entity, EntityBase};
use crate::net::java::JavaClient;
use crate::net::java::pending::PendingConnection;
use crate::net::{GameProfile, PacketRateLimiter, PlayerConfig};
use crate::server::Server;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Ends a read of everything queued so far. No real packet has this id.
const MARKER: i32 = i32::MAX;

/// A server with an overworld and a nether.
async fn server(
    folder: &tempfile::TempDir,
    player_collisions: bool,
) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    let basic = BasicConfiguration {
        default_level_name: folder.path().to_string_lossy().into_owned(),
        allow_end: false,
        ..Default::default()
    };
    let mut advanced = AdvancedConfiguration::default();
    advanced.networking.bedrock.online_mode = false;
    advanced.collisions.player_collisions = player_collisions;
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

fn overworld(server: &Server) -> Result<Arc<World>, &'static str> {
    server.worlds.load().first().cloned().ok_or("an overworld")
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
        Self::join_with(server, world, id, None)
    }

    /// Joins with the scoreboard of its own a plugin gave the player during the login.
    fn join_with(
        server: &Arc<Server>,
        world: &Arc<World>,
        id: u8,
        own: Option<Scoreboard>,
    ) -> Result<Self, String> {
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
        *player
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = own.map(Into::into);
        if !server.admit_player(world, &player) {
            return Err("the server did not admit the player".to_string());
        }
        player.send_scoreboard();
        server.send_no_collision_team(&player);
        Ok(Self {
            player,
            packets: TCPNetworkDecoder::new(peer),
        })
    }

    /// The packets queued for the client since the last call.
    async fn received(&mut self) -> Result<Vec<RawPacket>, Box<dyn std::error::Error>> {
        let java = self.player.client.java().ok_or("a Java client")?;
        java.try_enqueue_raw_packet_direct(MARKER, &[]);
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

    /// The packets about [`NO_COLLISION_TEAM`] queued since the last call: the method and
    /// the bytes after it.
    async fn no_collision_team(
        &mut self,
    ) -> Result<Vec<(i8, Vec<u8>)>, Box<dyn std::error::Error>> {
        // After a team change they come from a task of the server; yielding lets it run.
        tokio::task::yield_now().await;
        let mut packets = Vec::new();
        for packet in self.received().await? {
            let mut payload = &packet.payload[..];
            if packet.id == CSetPlayerTeam::to_id(CURRENT_MC_VERSION)
                && &*payload.get_str()? == NO_COLLISION_TEAM
            {
                packets.push((payload.get_i8()?, payload.to_vec()));
            }
        }
        Ok(packets)
    }
}

/// A length as a packet carries it: one byte while it fits an `i8`, as all here do.
fn length(count: usize) -> Result<u8, TryFromIntError> {
    i8::try_from(count).map(i8::cast_unsigned)
}

/// A string as a packet carries it.
fn string(text: &str) -> Result<Vec<u8>, TryFromIntError> {
    Ok([&[length(text.len())?], text.as_bytes()].concat())
}

/// A list of players as a team packet carries it.
fn players(names: &[&str]) -> Result<Vec<u8>, TryFromIntError> {
    let mut list = vec![length(names.len())?];
    for name in names {
        list.extend(string(name)?);
    }
    Ok(list)
}

/// The packet that creates [`NO_COLLISION_TEAM`] with `names` in it, as a 26.3 client
/// reads it.
fn created(names: &[&str]) -> Result<(i8, Vec<u8>), TryFromIntError> {
    const EMPTY_TEXT: [u8; 3] = [STRING_ID, 0, 0];
    const NAME_TAGS_ALWAYS: u8 = 0;
    const PUSH_OWN_TEAM: u8 = 3;
    const NO_COLOR: u8 = 0;
    const FRIENDLY_FIRE: u8 = 1;
    // A text is a string tag with a two byte length.
    let display_name = [&[STRING_ID, 0][..], &string(NO_COLLISION_TEAM)?].concat();
    let rest = [
        &display_name[..],
        &EMPTY_TEXT,
        &EMPTY_TEXT,
        &[NAME_TAGS_ALWAYS, PUSH_OWN_TEAM, NO_COLOR, FRIENDLY_FIRE],
        &players(names)?,
    ];
    Ok((TeamMethod::Create as i8, rest.concat()))
}

/// The packet that adds `names` to [`NO_COLLISION_TEAM`].
fn joined(names: &[&str]) -> Result<(i8, Vec<u8>), TryFromIntError> {
    Ok((TeamMethod::AddPlayers as i8, players(names)?))
}

/// The velocities of the clients' players, which it sets back to zero.
fn velocities(clients: &[&Client]) -> Vec<Vector3<f64>> {
    clients
        .iter()
        .map(|client| client.player.get_entity().velocity.swap(Vector3::default()))
        .collect()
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
async fn a_team_made_in_the_overworld_holds_its_player_in_the_nether() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, true).await?;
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

    let position = Vector3::new(0.5, 100.0, 0.5);
    let player = &traveller.player;
    player
        .teleport_world(nether.clone(), position, None, None)
        .await;
    let team = player
        .get_team()
        .ok_or("player1 has no team in the nether")?;
    assert_eq!((team.name.as_str(), team.color), ("red", NamedColor::Red));
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn packets_after_a_change_of_world_fit_what_the_client_holds() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, true).await?;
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

    let position = Vector3::new(0.5, 100.0, 0.5);
    let player = &traveller.player;
    player
        .teleport_world(nether.clone(), position, None, None)
        .await;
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
    let server = server(&folder, true).await?;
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
async fn an_objective_of_another_world_cannot_be_added_again() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, true).await?;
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
async fn a_joining_player_and_the_others_learn_who_has_no_team() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, false).await?;
    let world = &overworld(&server)?;
    let mut first = Client::join(&server, world, 1)?;
    assert_eq!(
        first.no_collision_team().await?,
        [created(&[])?, joined(&["player1"])?]
    );

    let mut second = Client::join(&server, world, 2)?;
    assert_eq!(
        second.no_collision_team().await?,
        [created(&["player1"])?, joined(&["player2"])?]
    );
    assert_eq!(first.no_collision_team().await?, [joined(&["player2"])?]);

    // A player in a team of the scoreboard is left there.
    scoreboard(world).add_team(world, team("red", &["player1", "player3"]));
    let mut third = Client::join(&server, world, 3)?;
    assert_eq!(third.no_collision_team().await?, [created(&["player2"])?]);
    assert!(first.no_collision_team().await?.is_empty());

    // A simulated player has no client, and the others have it in the team.
    let position = Vector3::new(9.5, 100.0, 0.5);
    let simulated = server.spawn_simulated_player(world, "simulated", position, GameMode::Survival);
    simulated.await?;
    assert_eq!(first.no_collision_team().await?, [joined(&["simulated"])?]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_player_leaving_a_team_joins_the_one_without_collisions_and_a_mob_does_not() -> TestResult
{
    let folder = tempfile::tempdir()?;
    let server = server(&folder, false).await?;
    let world = &overworld(&server)?;
    let mut client = Client::join(&server, world, 1)?;
    let mob = Uuid::from_u128(7).to_string();
    scoreboard(world).add_team(world, team("red", &["player1", &mob]));
    client.no_collision_team().await?;

    // `/team leave` (and `/team empty`, which goes one by one), a plugin's
    // `clear_team_players` and `/team remove`.
    for name in ["player1", &mob] {
        scoreboard(world).remove_player_from_team(world, "red", name);
    }
    assert_eq!(client.no_collision_team().await?, [joined(&["player1"])?]);
    for leave in [Scoreboard::clear_team_players, Scoreboard::remove_team] {
        for name in ["player1", &mob] {
            scoreboard(world).add_player_to_team(world, "red", name.to_string());
        }
        leave(&mut scoreboard(world), world, "red");
        assert_eq!(client.no_collision_team().await?, [joined(&["player1"])?]);
    }

    // `/team join` can leave a player in two teams. It has no team once it left both.
    for name in ["red", "blue"] {
        scoreboard(world).add_team(world, team(name, &["player1"]));
    }
    scoreboard(world).remove_team(world, "red");
    assert!(client.no_collision_team().await?.is_empty());
    scoreboard(world).remove_team(world, "blue");
    assert_eq!(client.no_collision_team().await?, [joined(&["player1"])?]);

    // A plugin can also change the scoreboard with the server as the target.
    scoreboard(world).add_team(world, team("green", &["player1"]));
    client.no_collision_team().await?;
    scoreboard(world).remove_player_from_team(server.as_ref(), "green", "player1");
    assert_eq!(client.no_collision_team().await?, [joined(&["player1"])?]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_team_in_a_scoreboard_of_a_players_own_keeps_its_member_on_that_client() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, false).await?;
    let world = &overworld(&server)?;
    let mut first = Client::join(&server, world, 1)?;
    let mut other = Client::join(&server, world, 2)?;
    // A plugin shows both a scoreboard of their own. Only the first one's has the player
    // that joins next in a team.
    let mut own = Scoreboard::default();
    own.add_team(&NoTarget, team("own", &["player3"]));
    for (client, own) in [(&first, own.clone()), (&other, Scoreboard::default())] {
        let java = client.player.as_java().ok_or("a Java player")?;
        java.set_scoreboard(Some(own));
    }
    first.no_collision_team().await?;
    other.no_collision_team().await?;

    let _third = Client::join(&server, world, 3)?;
    assert!(first.no_collision_team().await?.is_empty());
    assert_eq!(other.no_collision_team().await?, [joined(&["player3"])?]);

    // The same for a player that had the scoreboard before it joined, and going back
    // to the server's scoreboard does not create the team again.
    let mut fourth = Client::join_with(&server, world, 4, Some(own))?;
    assert_eq!(
        fourth.no_collision_team().await?,
        [created(&["player1", "player2"])?, joined(&["player4"])?]
    );
    fourth.player.reset_scoreboard();
    assert!(fourth.no_collision_team().await?.is_empty());
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_team_change_does_not_wait_for_a_players_own_scoreboard() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, false).await?;
    let world = &overworld(&server)?;
    let mut viewer = Client::join(&server, world, 1)?;
    let _member = Client::join(&server, world, 2)?;
    scoreboard(world).add_team(world, team("red", &["player2"]));
    viewer.no_collision_team().await?;

    // A player's own scoreboard is locked before the server's, so a change to the server's,
    // which holds that lock, must not wait for a player's own.
    let own = viewer
        .player
        .custom_scoreboard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let leave = std::thread::spawn({
        let world = world.clone();
        move || scoreboard(&world).remove_player_from_team(&world, "red", "player2")
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !leave.is_finished() {
        if std::time::Instant::now() > deadline {
            return Err("the change waited for the viewer's own scoreboard".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(own);
    leave.join().map_err(|_| "the change panicked")?;
    assert_eq!(viewer.no_collision_team().await?, [joined(&["player2"])?]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn the_team_without_collisions_holds_the_players_of_every_world() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, false).await?;
    let worlds = server.worlds.load();
    let [overworld, nether] = &worlds[..] else {
        return Err("an overworld and a nether".into());
    };
    let mut stays = Client::join(&server, overworld, 1)?;
    let mut waits = Client::join(&server, nether, 2)?;
    assert_eq!(
        waits.no_collision_team().await?,
        [created(&["player1"])?, joined(&["player2"])?]
    );
    let mut traveller = Client::join(&server, overworld, 3)?;
    assert_eq!(
        traveller.no_collision_team().await?,
        [created(&["player1", "player2"])?, joined(&["player3"])?]
    );
    assert_eq!(
        stays.no_collision_team().await?,
        [
            created(&[])?,
            joined(&["player1"])?,
            joined(&["player2"])?,
            joined(&["player3"])?,
        ]
    );
    assert_eq!(waits.no_collision_team().await?, [joined(&["player3"])?]);

    // As the rest of the scoreboard, the team is the server's: a change of world sends nothing.
    let position = Vector3::new(0.5, 100.0, 0.5);
    let player = &traveller.player;
    player
        .teleport_world(nether.clone(), position, None, None)
        .await;
    for client in [&mut stays, &mut waits, &mut traveller] {
        assert!(client.no_collision_team().await?.is_empty());
    }
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn only_players_without_a_team_stop_pushing_each_other() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, false).await?;
    let world = &overworld(&server)?;
    let first = Client::join(&server, world, 1)?;
    let second = Client::join(&server, world, 2)?;
    for (client, x) in [(&first, 0.5), (&second, 0.85)] {
        let entity = client.player.get_entity();
        entity.set_pos(Vector3::new(x, 100.0, 0.5));
    }
    first.player.push_entities();
    second.player.push_entities();
    assert_eq!(velocities(&[&first, &second]), [Vector3::default(); 2]);

    // A mob and a player push each other as ever, on the turn of either.
    let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(-0.2, 100.0, 0.5),
        &EntityType::COW,
    ));
    world.add_entity_silent(cow.clone());
    first.player.push_entities();
    assert_ne!(cow.get_entity().velocity.load(), Vector3::default());
    velocities(&[&first]);
    cow.get_living_entity()
        .ok_or("a living entity")?
        .push_entities(cow.as_ref());
    assert_ne!(velocities(&[&first]), [Vector3::default()]);

    // A team keeps its own rule, and its member collides as that rule says.
    scoreboard(world).add_team(world, team("red", &["player2"]));
    first.player.push_entities();
    assert_ne!(velocities(&[&second]), [Vector3::default()]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn with_player_collisions_on_no_client_hears_of_the_team_and_players_push_each_other()
-> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder, true).await?;
    let world = &overworld(&server)?;
    let mut first = Client::join(&server, world, 1)?;
    let mut second = Client::join(&server, world, 2)?;
    scoreboard(world).add_team(world, team("red", &["player1"]));
    scoreboard(world).remove_team(world, "red");
    assert!(first.no_collision_team().await?.is_empty());
    assert!(second.no_collision_team().await?.is_empty());

    for (client, x) in [(&first, 0.5), (&second, 0.85)] {
        let entity = client.player.get_entity();
        entity.set_pos(Vector3::new(x, 100.0, 0.5));
    }
    first.player.push_entities();
    let pushed = velocities(&[&first, &second]);
    assert!(
        pushed
            .iter()
            .all(|velocity| *velocity != Vector3::default())
    );
    shutdown(&server).await;
    Ok(())
}
