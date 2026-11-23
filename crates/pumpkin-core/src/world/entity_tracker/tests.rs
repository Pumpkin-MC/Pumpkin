use pumpkin_protocol::java::client::play::CSpawnEntity;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_protocol::{RawPacket, ServerPacket};

use super::*;
use crate::entity::passive::cow::CowEntity;
use crate::entity::player::client_move::{ClientMove, ClientMoveOutcome};
use crate::plugin::server::packet::PacketSentEvent;
use crate::plugin::{BoxFuture, EventPriority, EventRwHandler};
use crate::server::Server;
use crate::test_support::{Client, TestResult, count, id, shutdown, world};
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

/// Ticks between two updates of a player, vanilla `updateInterval`.
const PLAYER_INTERVAL: usize = EntityType::PLAYER.update_interval as usize;

/// Where a client that got `packets` draws entity `entity_id`, starting from `pos`.
fn drawn_at(
    mut pos: Option<Vector3<f64>>,
    entity_id: i32,
    packets: &[RawPacket],
) -> Result<Option<Vector3<f64>>, Box<dyn std::error::Error>> {
    let version = CURRENT_MC_VERSION;
    let step = |pos: Option<Vector3<f64>>, delta: Vector3<i16>| {
        let delta = Vector3::new(f64::from(delta.x), f64::from(delta.y), f64::from(delta.z));
        pos.map(|pos| pos + delta * (1.0 / TRUNCATION_STEPS))
    };
    for packet in packets {
        let mut payload = &packet.payload[..];
        if packet.id == id::<CSpawnEntity>() {
            let spawn = CSpawnEntity::read_packet_data(payload, &version)?;
            if spawn.entity_id.0 == entity_id {
                pos = Some(spawn.position);
            }
        } else if packet.id == id::<CUpdateEntityPos>() {
            let packet = CUpdateEntityPos::read(&mut payload, &version)?;
            if packet.entity_id.0 == entity_id {
                pos = step(pos, packet.delta);
            }
        } else if packet.id == id::<CUpdateEntityPosRot>() {
            let packet = CUpdateEntityPosRot::read(&mut payload, &version)?;
            if packet.entity_id.0 == entity_id {
                pos = step(pos, packet.delta);
            }
        } else if packet.id == id::<CRemoveEntities>() {
            for _ in 0..payload.get_var_int()?.0 {
                if payload.get_var_int()?.0 == entity_id {
                    pos = None;
                }
            }
        } else if packet.id == id::<CEntityPositionSync>()
            && payload.get_var_int()?.0 == entity_id
            && pos.is_some()
        {
            // A linear path: just the end position.
            payload.get_var_int()?;
            pos = Some(Vector3::new(
                payload.get_f64_be()?,
                payload.get_f64_be()?,
                payload.get_f64_be()?,
            ));
        }
    }
    Ok(pos)
}

/// Whether a packet with this id and payload spawns entity `entity_id`.
fn spawns_entity(packet_id: i32, payload: &[u8], entity_id: i32) -> bool {
    packet_id == id::<CSpawnEntity>()
        && CSpawnEntity::read_packet_data(payload, &CURRENT_MC_VERSION)
            .is_ok_and(|spawn| spawn.entity_id.0 == entity_id)
}

/// How many of `packets` spawn entity `entity_id`.
fn spawns(packets: &[RawPacket], entity_id: i32) -> usize {
    packets
        .iter()
        .filter(|packet| spawns_entity(packet.id, &packet.payload, entity_id))
        .count()
}

/// How many of `packets` remove entity `entity_id`.
fn removals(packets: &[RawPacket], entity_id: i32) -> usize {
    let removed = |packet: &&RawPacket| {
        let mut payload = &packet.payload[..];
        packet.id == id::<CRemoveEntities>()
            && payload.get_var_int().is_ok_and(|count| {
                (0..count.0).any(|_| payload.get_var_int().is_ok_and(|id| id.0 == entity_id))
            })
    };
    packets.iter().filter(removed).count()
}

fn assert_close(drawn: Option<Vector3<f64>>, actual: Vector3<f64>) {
    // Deltas are sent in 1/`TRUNCATION_STEPS` of a block.
    assert!(
        drawn.is_some_and(|drawn| (drawn - actual).length() < 0.001),
        "drawn at {drawn:?}, is at {actual:?}"
    );
}

#[tokio::test]
async fn watchers_follow_a_player_from_the_tracker() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, walker.entity_id(), &watcher.received().await?)?;
    assert_close(drawn, entity.pos.load());

    // Vanilla sends a player every `updateInterval` ticks.
    let steps = 6u8;
    let mut moves = 0;
    for step in 1..=steps {
        entity.set_pos(Vector3::new(
            0.2f64.mul_add(f64::from(step), 0.5),
            100.0,
            0.5,
        ));
        world.entity_tracker.update_all(&world);
        let packets = watcher.received().await?;
        moves += count::<CUpdateEntityPos>(&packets);
        drawn = drawn_at(drawn, walker.entity_id(), &packets)?;
    }
    assert_eq!(moves, usize::from(steps) / PLAYER_INTERVAL);
    assert_close(drawn, entity.pos.load());

    // A short teleport and a long one, each followed by a step.
    for jump in [3.0, 40.0] {
        let pos = entity.pos.load();
        let target = Vector3::new(pos.x + jump, pos.y, pos.z);
        walker.player.teleport(target, None, None, world.clone());
        // The teleport alone reaches the watcher with the next update.
        for _ in 0..PLAYER_INTERVAL {
            world.entity_tracker.update_all(&world);
        }
        drawn = drawn_at(drawn, walker.entity_id(), &watcher.received().await?)?;
        assert_close(drawn, target);
        for step in 1..=2 {
            entity.set_pos(Vector3::new(
                target.x,
                pos.y,
                0.1f64.mul_add(f64::from(step), pos.z),
            ));
            world.entity_tracker.update_all(&world);
        }
        drawn = drawn_at(drawn, walker.entity_id(), &watcher.received().await?)?;
        assert_close(drawn, entity.pos.load());
    }
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_respawned_or_removed_player_is_redrawn_or_gone() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, walker.entity_id(), &watcher.received().await?)?;

    // Vanilla `PlayerList.respawn`: the old entity goes, a fresh one appears elsewhere.
    let respawn = Vector3::new(30.5, 100.0, 0.5);
    entity.set_pos(respawn);
    let tracked: Arc<dyn EntityBase> = walker.player.clone();
    world.entity_tracker.respawn_entity(&tracked, &world);
    entity.set_pos(Vector3::new(30.5, 100.0, 1.5));
    for _ in 0..PLAYER_INTERVAL {
        world.entity_tracker.update_all(&world);
    }
    let packets = watcher.received().await?;
    assert_eq!(removals(&packets, walker.entity_id()), 1);
    assert_eq!(spawns(&packets, walker.entity_id()), 1);
    drawn = drawn_at(drawn, walker.entity_id(), &packets)?;
    assert_close(drawn, entity.pos.load());

    world
        .entity_tracker
        .remove_entity(walker.player.as_ref(), &world);
    world.entity_tracker.update_all(&world);
    drawn = drawn_at(drawn, walker.entity_id(), &watcher.received().await?)?;
    assert!(drawn.is_none());
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_spectator_is_hidden_and_its_moves_stay_private() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut ghost = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, ghost.entity_id(), &watcher.received().await?)?;
    assert!(drawn.is_some());

    // Neither of them moves: the change of game mode alone hides the player.
    assert!(ghost.player.set_gamemode(GameMode::Spectator));
    world.entity_tracker.update_all(&world);
    drawn = drawn_at(drawn, ghost.entity_id(), &watcher.received().await?)?;
    assert!(drawn.is_none());

    // Its movement reaches nobody, while it still follows the others.
    ghost.received().await?;
    let steps = 4u8;
    for step in 1..=steps {
        let x = 0.2 * f64::from(step);
        ghost
            .player
            .get_entity()
            .set_pos(Vector3::new(0.5 + x, 100.0, 0.5));
        watcher
            .player
            .get_entity()
            .set_pos(Vector3::new(3.5 + x, 100.0, 0.5));
        world.entity_tracker.update_all(&world);
    }
    assert!(watcher.received().await?.is_empty());
    assert_eq!(
        count::<CUpdateEntityPos>(&ghost.received().await?),
        usize::from(steps) / PLAYER_INTERVAL
    );
    shutdown(&server).await;
    Ok(())
}

/// The end of a tick: velocity changes, then the tracker pass.
fn end_tick(world: &World) {
    for player in world.players.load().iter() {
        player.send_velocity_changes();
    }
    world.entity_tracker.update_all(world);
}

#[tokio::test]
async fn a_pushed_player_reaches_its_watchers_between_two_updates() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    end_tick(&world);
    let mut drawn = drawn_at(None, walker.entity_id(), &watcher.received().await?)?;

    // Vanilla `needsSync`: the pass after a push sends the player, between two updates too.
    entity.set_pos(Vector3::new(0.7, 100.0, 0.5));
    entity.push_by(Vector3::new(0.05, 0.0, 0.0));
    end_tick(&world);
    let packets = watcher.received().await?;
    assert_eq!(count::<CUpdateEntityPos>(&packets), 1);
    drawn = drawn_at(drawn, walker.entity_id(), &packets)?;
    assert_close(drawn, entity.pos.load());

    // Without a push it waits for its updates again: the second step is not sent yet.
    for x in [0.9, 1.1] {
        entity.set_pos(Vector3::new(x, 100.0, 0.5));
        end_tick(&world);
        drawn = drawn_at(drawn, walker.entity_id(), &watcher.received().await?)?;
    }
    assert_close(drawn, Vector3::new(0.9, 100.0, 0.5));
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_player_jumping_between_two_updates_takes_off_at_once() -> TestResult {
    let (_folder, server, world) = world().await?;
    let jumper = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    jumper.player.client_loaded.store(true, Relaxed);
    jumper.player.get_entity().on_ground.store(true, Relaxed);
    end_tick(&world);
    watcher.received().await?;

    let take_off = ClientMove {
        position: Some(Vector3::new(0.5, 100.42, 0.5)),
        yaw: None,
        pitch: None,
        head_yaw: None,
        on_ground: false,
        horizontal_collision: false,
    };
    let applied = jumper.player.apply_client_move(&server, take_off);
    assert_eq!(applied, ClientMoveOutcome::Applied);
    end_tick(&world);
    let packets = watcher.received().await?;
    // Vanilla `jumpFromGround` sets `needsSync`: a full position, the on ground flag changed,
    // one tick after the last update.
    assert_eq!(count::<CEntityPositionSync>(&packets), 1);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_player_hit_between_the_velocity_changes_and_the_pass_still_gets_its_knockback()
-> TestResult {
    let (_folder, server, world) = world().await?;
    let mut victim = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let victim_id = victim.entity_id();
    end_tick(&world);
    victim.received().await?;

    // A hit from another thread, like a console command, after the velocity changes of a
    // tick and before its tracker pass.
    for player in world.players.load().iter() {
        player.send_velocity_changes();
    }
    let entity = victim.player.get_entity();
    entity.velocity.store(Vector3::new(0.4, 0.3, 0.0));
    entity.mark_hurt();
    world.entity_tracker.update_all(&world);
    end_tick(&world);

    let own = victim
        .received()
        .await?
        .iter()
        .filter(|packet| {
            packet.id == id::<CEntityVelocity>()
                && (&packet.payload[..])
                    .get_var_int()
                    .is_ok_and(|entity_id| entity_id.0 == victim_id)
        })
        .count();
    assert_eq!(own, 1);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_riding_player_turns_but_moves_with_its_vehicle() -> TestResult {
    let (_folder, server, world) = world().await?;
    let rider = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 100.0, 0.5),
        &EntityType::COW,
    ));
    world.entity_tracker.add_entity(&cow, &world);
    let entity = rider.player.get_entity();
    cow.get_entity()
        .add_passenger_silently(cow.clone(), rider.player.clone());
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, rider.entity_id(), &watcher.received().await?)?;

    // Vanilla sends a passenger's rotation only: the client moves it with the vehicle.
    let steps = 4u8;
    for step in 1..=steps {
        let pos = Vector3::new(0.2f64.mul_add(f64::from(step), 0.5), 100.0, 0.5);
        cow.get_entity().set_pos(pos);
        entity.set_pos(pos);
        entity.set_rotation(10.0 * f32::from(step), 0.0);
        world.entity_tracker.update_all(&world);
    }
    let packets = watcher.received().await?;
    let moved = |packet: &RawPacket| {
        let mut payload = &packet.payload[..];
        (packet.id == id::<CUpdateEntityPos>()
            || packet.id == id::<CUpdateEntityPosRot>()
            || packet.id == id::<CEntityPositionSync>())
            && payload
                .get_var_int()
                .is_ok_and(|id| id.0 == rider.entity_id())
    };
    assert!(!packets.iter().any(moved));
    assert_eq!(
        count::<CUpdateEntityRot>(&packets),
        usize::from(steps) / PLAYER_INTERVAL
    );

    // Off the vehicle the next update is a full position.
    cow.get_entity().remove_passenger(rider.entity_id());
    entity.set_pos(Vector3::new(2.0, 100.0, 2.5));
    for _ in 0..PLAYER_INTERVAL {
        world.entity_tracker.update_all(&world);
    }
    let packets = watcher.received().await?;
    assert_eq!(count::<CEntityPositionSync>(&packets), 1);
    drawn = drawn_at(drawn, rider.entity_id(), &packets)?;
    assert_close(drawn, entity.pos.load());
    shutdown(&server).await;
    Ok(())
}

/// Stands in for a plugin that translates packets for an older client.
struct RenumbersPackets;
const RENUMBERED: i32 = 1000;
impl EventRwHandler<PacketSentEvent> for RenumbersPackets {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        event.packet_id += RENUMBERED;
        Box::pin(async {})
    }
}

/// Makes `viewer` a player that got the chunk of `entity`, wherever it stands.
fn send_chunk_of(entity: &Entity, viewer: &Client) {
    let chunk = entity.chunk_pos.load();
    viewer
        .player
        .watched_section
        .store(Cylindrical::new(chunk, get_view_distance(&viewer.player)));
    viewer
        .player
        .chunk_sender
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .mark_sent_out_of_band(chunk);
}

/// Stands in for a join that reaches the tracker while it sends a movement.
struct PairsMidPass {
    walker: i32,
    viewer: Arc<Player>,
    near: Vector3<f64>,
    paired: AtomicBool,
}
impl EventRwHandler<PacketSentEvent> for PairsMidPass {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        // The walker's own copy of its metadata is queued right after its movement.
        if event.packet_id == id::<CSetEntityMetadata>()
            && event.player.entity_id() == self.walker
            && !self.paired.swap(true, Relaxed)
        {
            let world = server.worlds.load()[0].clone();
            self.viewer.get_entity().set_pos(self.near);
            world
                .entity_tracker
                .pair_new_player_with_tracked_entities(&self.viewer, &world);
        }
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watcher_paired_right_after_a_move_draws_the_player_where_it_is() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let _watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    // Out of range, with the walker's chunk already sent.
    let mut viewer = Client::join(&server, 3, Vector3::new(1000.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    send_chunk_of(entity, &viewer);
    world.entity_tracker.update_all(&world);
    viewer.received().await?;
    server.plugin_manager.register_blocking(
        Arc::new(PairsMidPass {
            walker: walker.entity_id(),
            viewer: viewer.player.clone(),
            near: Vector3::new(5.5, 100.0, 0.5),
            paired: AtomicBool::new(false),
        }),
        EventPriority::Normal,
        None,
    );

    entity.set_pos(Vector3::new(1.5, 100.0, 0.5));
    entity.set_sneaking(true);
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, walker.entity_id(), &viewer.received().await?)?;
    assert_close(drawn, entity.pos.load());

    for step in 1..=4 {
        entity.set_pos(Vector3::new(
            0.2f64.mul_add(f64::from(step), 1.5),
            100.0,
            0.5,
        ));
        world.entity_tracker.update_all(&world);
    }
    // The last step goes out on the next even tick.
    world.entity_tracker.update_all(&world);
    drawn = drawn_at(drawn, walker.entity_id(), &viewer.received().await?)?;
    assert_close(drawn, entity.pos.load());
    shutdown(&server).await;
    Ok(())
}

/// Stands in for a plugin that runs `act` once, when the spawn packet of `entity_id` goes out.
struct OnSpawnPacket<F> {
    entity_id: i32,
    seen: AtomicBool,
    act: F,
}
impl<F: Fn(&Arc<Server>) + Send + Sync + 'static> EventRwHandler<PacketSentEvent>
    for OnSpawnPacket<F>
{
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        if spawns_entity(event.packet_id, &event.payload, self.entity_id)
            && !self.seen.swap(true, Relaxed)
        {
            (self.act)(server);
        }
        Box::pin(async {})
    }
}

/// Registers an [`OnSpawnPacket`] on `server`.
fn on_spawn_packet<F: Fn(&Arc<Server>) + Send + Sync + 'static>(
    server: &Arc<Server>,
    entity_id: i32,
    act: F,
) -> Arc<OnSpawnPacket<F>> {
    let plugin = Arc::new(OnSpawnPacket {
        entity_id,
        seen: AtomicBool::new(false),
        act,
    });
    server
        .plugin_manager
        .register_blocking(plugin.clone(), EventPriority::Normal, None);
    plugin
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_sees_a_spawn_packet_with_the_watchers_unlocked() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    // Out of range, with the walker's chunk already sent.
    let mut viewer = Client::join(&server, 2, Vector3::new(1000.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    send_chunk_of(entity, &viewer);
    world.entity_tracker.update_all(&world);
    viewer.received().await?;
    let tracked = world
        .entity_tracker
        .get_tracked_entity(walker.entity_id())
        .ok_or("the walker is tracked")?;
    // A plugin asks the tracker about the walker when its spawn packet goes out, at the
    // moment the walker's next movement is sent.
    let locked = Arc::new(AtomicBool::new(false));
    let asked = locked.clone();
    let plugin = on_spawn_packet(&server, walker.entity_id(), move |server| {
        // For writing: a plugin may also remove a watcher, and whoever only reads the
        // watchers keeps that waiting too. The probe is let go before the movement.
        let unlocked = tracked.seen_by.try_write().is_ok();
        if unlocked {
            let world = server.worlds.load()[0].clone();
            tracked
                .entity
                .get_entity()
                .set_pos(Vector3::new(1.5, 100.0, 0.5));
            // A player is sent once every `updateInterval` passes.
            for _ in 0..PLAYER_INTERVAL {
                tracked.send_changes(&world);
            }
        } else {
            asked.store(true, Relaxed);
        }
    });

    viewer
        .player
        .get_entity()
        .set_pos(Vector3::new(5.5, 100.0, 0.5));
    world
        .entity_tracker
        .pair_new_player_with_tracked_entities(&viewer.player, &world);
    assert!(plugin.seen.load(Relaxed));
    assert!(
        !locked.load(Relaxed),
        "the watchers are locked while a plugin sees the spawn packet"
    );

    // The move went out while the spawn packet did, so the next pass pairs the two anew.
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, walker.entity_id(), &viewer.received().await?)?;
    assert_close(drawn, entity.pos.load());
    for step in 1..=4 {
        entity.set_pos(Vector3::new(
            0.2f64.mul_add(f64::from(step), 1.5),
            100.0,
            0.5,
        ));
        world.entity_tracker.update_all(&world);
    }
    world.entity_tracker.update_all(&world);
    drawn = drawn_at(drawn, walker.entity_id(), &viewer.received().await?)?;
    assert_close(drawn, entity.pos.load());
    shutdown(&server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_player_respawning_while_its_spawn_packet_goes_out_stays_drawn() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    // Out of range, with the walker's chunk already sent.
    let mut viewer = Client::join(&server, 2, Vector3::new(1000.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    send_chunk_of(entity, &viewer);
    world.entity_tracker.update_all(&world);
    viewer.received().await?;
    // The walker respawns while its spawn packet for the viewer goes out.
    let respawned: Arc<dyn EntityBase> = walker.player.clone();
    let plugin = on_spawn_packet(&server, walker.entity_id(), move |server| {
        let world = server.worlds.load()[0].clone();
        world.entity_tracker.respawn_entity(&respawned, &world);
    });

    // Paired by the tracker pass.
    viewer
        .player
        .get_entity()
        .set_pos(Vector3::new(5.5, 100.0, 0.5));
    world
        .entity_tracker
        .update_player_position(&viewer.player, &world);
    world.entity_tracker.update_all(&world);
    assert!(plugin.seen.load(Relaxed));

    // The removal took the respawned player from the watcher too, so the next pass pairs
    // the two anew.
    world.entity_tracker.update_all(&world);
    let drawn = drawn_at(None, walker.entity_id(), &viewer.received().await?)?;
    assert_close(drawn, entity.pos.load());
    shutdown(&server).await;
    Ok(())
}

/// Runs `work` on a thread of its own and waits for it, though not for good: a tracker that
/// holds on to its entity map while it queues a packet never comes back from a plugin that
/// changes the map.
fn in_time(work: impl FnOnce() + Send + 'static) -> Result<(), &'static str> {
    let (done, waiting) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    waiting
        .recv_timeout(std::time::Duration::from_secs(10))
        .map_err(|_| "the plugin waits for the entity map the tracker holds on to")
}

fn cow_at(world: &Arc<World>, z: f64) -> Arc<dyn EntityBase> {
    let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 100.0, z),
        &EntityType::COW,
    ));
    world.entity_tracker.add_entity(&cow, world);
    cow
}

/// Stands in for a plugin that changes what is tracked while a player is paired with it. It
/// respawns the cow whose spawn packet it sees first and removes the two others. One of
/// those it tracks again when it sees the player lose it.
struct RetracksWhilePaired {
    cows: [Arc<dyn EntityBase>; 3],
    /// Which of the cows it respawned.
    respawned: std::sync::OnceLock<usize>,
    /// Whether the cow it brings back is tracked again.
    back: AtomicBool,
}
impl RetracksWhilePaired {
    /// The cow that stays removed and the one that comes back.
    const fn removed(respawned: usize) -> [usize; 2] {
        [(respawned + 1) % 3, (respawned + 2) % 3]
    }
}
impl EventRwHandler<PacketSentEvent> for RetracksWhilePaired {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        let world = server.worlds.load()[0].clone();
        let tracker = &world.entity_tracker;
        let spawned = self.cows.iter().position(|cow| {
            spawns_entity(event.packet_id, &event.payload, cow.get_entity().entity_id)
        });
        if let Some(spawned) = spawned
            && self.respawned.set(spawned).is_ok()
        {
            tracker.respawn_entity(&self.cows[spawned], &world);
            for cow in Self::removed(spawned) {
                tracker.remove_entity(self.cows[cow].as_ref(), &world);
            }
        } else if let Some(&respawned) = self.respawned.get() {
            let returns = &self.cows[Self::removed(respawned)[1]];
            let packet = RawPacket {
                id: event.packet_id,
                payload: event.payload.clone(),
            };
            if removals(&[packet], returns.get_entity().entity_id) == 1
                && !self.back.swap(true, Relaxed)
            {
                tracker.add_entity(returns, &world);
            }
        }
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_player_is_paired_with_what_is_tracked_once_its_packets_are_out() -> TestResult {
    // A join, a respawn in another world and a chunk that was just sent.
    let ways: [fn(&World, &Arc<Player>); 3] = [
        |world, player| {
            let tracker = &world.entity_tracker;
            tracker.pair_new_player_with_tracked_entities(player, world);
        },
        |world, player| world.entity_tracker.repair_respawned_player(player, world),
        |world, player| {
            let chunks = [player.get_entity().chunk_pos.load()];
            let tracker = &world.entity_tracker;
            tracker.update_player_chunks(player, world, &chunks);
        },
    ];
    for pair in ways {
        let (_folder, server, world) = world().await?;
        let cows = [0.5, 2.5, 4.5].map(|z| cow_at(&world, z));
        // Out of range, with the chunk of the cows already sent.
        let mut viewer = Client::join(&server, 1, Vector3::new(1000.5, 100.0, 0.5));
        send_chunk_of(cows[0].get_entity(), &viewer);
        viewer.received().await?;
        let plugin = Arc::new(RetracksWhilePaired {
            cows: cows.clone(),
            respawned: std::sync::OnceLock::new(),
            back: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(plugin.clone(), EventPriority::Normal, None);

        viewer
            .player
            .get_entity()
            .set_pos(Vector3::new(5.5, 100.0, 0.5));
        let (player, paired) = (viewer.player.clone(), world.clone());
        in_time(move || pair(&paired, &player))?;
        let respawned = *plugin.respawned.get().ok_or("a cow was spawned")?;
        let [gone, returned] = RetracksWhilePaired::removed(respawned);

        // The two removed cows were still on the list the player was paired from, and are
        // taken from the player again. That also took the cow that was tracked again in
        // between, so it starts over in the next pass like the respawned one.
        world.entity_tracker.update_all(&world);
        let packets = viewer.received().await?;
        for cow in [respawned, returned] {
            let cow = cows[cow].get_entity();
            assert_close(drawn_at(None, cow.entity_id, &packets)?, cow.pos.load());
        }
        let gone = cows[gone].get_entity();
        assert!(drawn_at(None, gone.entity_id, &packets)?.is_none());
        shutdown(&server).await;
    }
    Ok(())
}

/// Stands in for a plugin that respawns an entity when it sees it being removed for a player.
struct RespawnsWhenRemoved {
    cow: Arc<dyn EntityBase>,
    removed: AtomicBool,
}
impl EventRwHandler<PacketSentEvent> for RespawnsWhenRemoved {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        let packet = RawPacket {
            id: event.packet_id,
            payload: event.payload.clone(),
        };
        if removals(&[packet], self.cow.get_entity().entity_id) == 1
            && !self.removed.swap(true, Relaxed)
        {
            let world = server.worlds.load()[0].clone();
            world.entity_tracker.respawn_entity(&self.cow, &world);
        }
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_leaving_player_is_taken_off_what_is_tracked_with_the_entity_map_free() -> TestResult {
    let (_folder, server, world) = world().await?;
    let cow = cow_at(&world, 0.5);
    let leaver = Client::join(&server, 1, Vector3::new(5.5, 100.0, 0.5));
    let plugin = Arc::new(RespawnsWhenRemoved {
        cow: cow.clone(),
        removed: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking(plugin.clone(), EventPriority::Normal, None);

    let (player, left) = (leaver.player.clone(), world.clone());
    in_time(move || left.entity_tracker.remove_entity(player.as_ref(), &left))?;
    assert!(plugin.removed.load(Relaxed));
    assert!(
        world
            .entity_tracker
            .has_entity_with_id(cow.get_entity().entity_id)
    );
    shutdown(&server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_client_gets_the_tracker_packets_translated() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    world.entity_tracker.update_all(&world);
    watcher.received().await?;
    if let Some(java) = watcher.player.client.java() {
        java.version.store(JavaMinecraftVersion::V_1_21_4);
    }
    server.plugin_manager.register_blocking(
        Arc::new(RenumbersPackets),
        EventPriority::Normal,
        None,
    );

    let steps = 6u8;
    for step in 1..=steps {
        let x = 0.2f64.mul_add(f64::from(step), 0.5);
        walker
            .player
            .get_entity()
            .set_pos(Vector3::new(x, 100.0, 0.5));
        world.entity_tracker.update_all(&world);
    }
    let ids: Vec<i32> = watcher.received().await?.iter().map(|p| p.id).collect();
    let moves = usize::from(steps) / PLAYER_INTERVAL;
    assert_eq!(ids, vec![id::<CUpdateEntityPos>() + RENUMBERED; moves]);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn watchers_follow_a_player_while_the_game_is_frozen() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    world.entity_tracker.update_all(&world);
    let drawn = drawn_at(None, walker.entity_id(), &watcher.received().await?)?;

    server.tick_rate_manager.set_frozen(&server, true);
    entity.set_pos(Vector3::new(1.5, 100.0, 0.5));
    for _ in 0..PLAYER_INTERVAL {
        server.tick_rate_manager.tick();
        server.tick();
    }
    assert!(!server.tick_rate_manager.runs_normally());
    let drawn = drawn_at(drawn, walker.entity_id(), &watcher.received().await?)?;
    assert_close(drawn, entity.pos.load());
    shutdown(&server).await;
    Ok(())
}
