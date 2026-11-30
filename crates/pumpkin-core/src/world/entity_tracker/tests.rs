use pumpkin_protocol::java::client::play::CSpawnEntity;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_protocol::{RawPacket, ServerPacket};

use super::*;
use crate::entity::passive::cow::CowEntity;
use crate::entity::player::client_move::{ClientMove, ClientMoveOutcome};
use crate::entity::r#type::from_type;
use crate::plugin::player::player_velocity::PlayerVelocityEvent;
use crate::plugin::server::packet::PacketSentEvent;
use crate::plugin::{BoxFuture, EventPriority, EventRoHandler, EventRwHandler};
use crate::server::Server;
use crate::test_support::{Client, TestResult, count, id, shutdown, world};
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;

/// Ticks between two updates of a player, vanilla `updateInterval`.
const PLAYER_INTERVAL: usize = EntityType::PLAYER.update_interval as usize;
/// The same for a cow.
const COW_INTERVAL: usize = EntityType::COW.update_interval as usize;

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
            // A linear path is its end position, a stepped one ends at its last step.
            let stepped = payload.get_var_int()?.0 == 1;
            let positions = if stepped { payload.get_var_int()?.0 } else { 1 };
            for _ in 0..positions {
                pos = Some(Vector3::new(
                    payload.get_f64_be()?,
                    payload.get_f64_be()?,
                    payload.get_f64_be()?,
                ));
                if stepped {
                    payload.get_var_int()?;
                }
            }
        }
    }
    Ok(pos)
}

/// The ticks of the steps of every move of entity `entity_id` in `packets`, read as a 26.3
/// client reads them. A linear move has none.
fn steps_of(
    packets: &[RawPacket],
    entity_id: i32,
) -> Result<Vec<Vec<i32>>, Box<dyn std::error::Error>> {
    let mut moves = Vec::new();
    for packet in packets {
        let mut payload = &packet.payload[..];
        let relative =
            packet.id == id::<CUpdateEntityPos>() || packet.id == id::<CUpdateEntityPosRot>();
        if (!relative && packet.id != id::<CEntityPositionSync>())
            || payload.get_var_int()?.0 != entity_id
        {
            continue;
        }
        let mut steps = Vec::new();
        if relative {
            // The on ground flag and the step count, then each step: its ticks and a delta.
            for _ in 0..payload.get_var_int()?.0 >> 1 {
                steps.push(payload.get_var_int()?.0);
                for _ in 0..3 {
                    payload.get_i16_be()?;
                }
            }
        } else if payload.get_var_int()?.0 == 1 {
            // A stepped path: each step is a position and its ticks.
            for _ in 0..payload.get_var_int()?.0 {
                for _ in 0..3 {
                    payload.get_f64_be()?;
                }
                steps.push(payload.get_var_int()?.0);
            }
        }
        moves.push(steps);
    }
    Ok(moves)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watcher_follows_every_player_of_a_crowd_through_a_tick() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut watcher = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let walkers: Vec<Client> = (0..12u32)
        .map(|i| {
            let pos = Vector3::new(2.5, 100.0, f64::from(i) + 0.5);
            Client::join(&server, 2 + u64::from(i), pos)
        })
        .collect();
    world.entity_tracker.update_all(&world);
    let spawned = watcher.received().await?;
    let mut drawn = Vec::new();
    for walker in &walkers {
        drawn.push(drawn_at(None, walker.entity_id(), &spawned)?);
    }

    // As in a tick: what the passes queue waits for the end of it.
    let java = watcher.player.client.java().expect("a Java player");
    java.suspend_flushing();
    let steps = 4u8;
    for step in 1..=steps {
        for (i, walker) in walkers.iter().enumerate() {
            let pos = walker.player.get_entity().pos.load();
            let stride = 0.05 * f64::from(step) * (i + 1) as f64 / 4.0;
            walker
                .player
                .get_entity()
                .set_pos(Vector3::new(pos.x + stride, pos.y, pos.z));
        }
        world.entity_tracker.update_all(&world);
    }
    java.resume_flushing();

    let packets = watcher.received().await?;
    // Vanilla sends each player once every `updateInterval` ticks.
    let moves = usize::from(steps) / PLAYER_INTERVAL;
    assert_eq!(count::<CUpdateEntityPos>(&packets), moves * walkers.len());
    for (walker, drawn) in walkers.iter().zip(drawn) {
        let drawn = drawn_at(drawn, walker.entity_id(), &packets)?;
        assert_close(drawn, walker.player.get_entity().pos.load());
    }
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_pass_pairs_and_unpairs_who_changed_and_leaves_the_rest_alone() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut watcher = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let stays = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let leaves = Client::join(&server, 3, Vector3::new(0.5, 100.0, 3.5));
    let arrives = Client::join(&server, 4, Vector3::new(4000.5, 100.0, 0.5));
    world.entity_tracker.update_all(&world);
    let packets = watcher.received().await?;
    assert!(drawn_at(None, stays.entity_id(), &packets)?.is_some());
    assert!(drawn_at(None, leaves.entity_id(), &packets)?.is_some());
    assert!(drawn_at(None, arrives.entity_id(), &packets)?.is_none());

    // Whether `packets` leave the entity drawn.
    let kept = |packets: &[RawPacket], entity_id: i32| {
        drawn_at(Some(Vector3::default()), entity_id, packets).map(|drawn| drawn.is_some())
    };

    // One walks off, one walks up and one takes a step, all in the same tick.
    let far = Vector3::new(4000.5, 100.0, 40.5);
    leaves.player.get_entity().set_pos(far);
    let near = Vector3::new(0.5, 100.0, -3.5);
    arrives.player.get_entity().set_pos(near);
    let step = Vector3::new(3.7, 100.0, 0.5);
    stays.player.get_entity().set_pos(step);
    world.entity_tracker.update_all(&world);
    let packets = watcher.received().await?;
    assert_eq!(spawns(&packets, stays.entity_id()), 0);
    assert!(kept(&packets, stays.entity_id())?);
    assert!(!kept(&packets, leaves.entity_id())?);
    assert_eq!(spawns(&packets, arrives.entity_id()), 1);
    let mut drawn = drawn_at(None, arrives.entity_id(), &packets)?;

    // Nothing changes any more: nobody is drawn or removed a second time.
    for _ in 0..PLAYER_INTERVAL {
        world.entity_tracker.update_all(&world);
        let packets = watcher.received().await?;
        for entity_id in [stays.entity_id(), arrives.entity_id(), leaves.entity_id()] {
            assert_eq!(spawns(&packets, entity_id), 0);
        }
        assert_eq!(count::<CRemoveEntities>(&packets), 0);
        drawn = drawn_at(drawn, arrives.entity_id(), &packets)?;
    }
    assert_close(drawn, near);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn head_turns_wait_for_the_update_interval() -> TestResult {
    let (_folder, server, world) = world().await?;
    let turner = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    world.entity_tracker.update_all(&world);
    watcher.received().await?;

    let ticks = 4u8;
    let mut turns = 0;
    for tick in 1..=ticks {
        turner
            .player
            .get_entity()
            .head_yaw
            .store(10.0 * f32::from(tick));
        world.entity_tracker.update_all(&world);
        turns += count::<CHeadRot>(&watcher.received().await?);
    }
    // Vanilla sends the head inside the same `updateInterval` block as the body.
    assert_eq!(turns, usize::from(ticks) / PLAYER_INTERVAL);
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
async fn a_player_teleported_out_of_range_inside_its_section_is_removed() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut watcher = Client::join(&server, 1, Vector3::new(5.0, 100.0, 0.5));
    // Two blocks inside the watcher's range, in a section that goes on four blocks past it.
    let range = f64::from(get_view_distance(&watcher.player).get()) * 16.0;
    let pos = Vector3::new(5.0 + range - 2.0, 100.0, 0.5);
    let traveller = Client::join(&server, 2, pos);
    send_chunk_of(traveller.player.get_entity(), &watcher);
    world
        .entity_tracker
        .update_player_position(&watcher.player, &world);
    world.entity_tracker.update_all(&world);
    assert_eq!(spawns(&watcher.received().await?, traveller.entity_id()), 1);

    let target = Vector3::new(pos.x + 4.0, pos.y, pos.z);
    traveller.player.teleport(target, None, None, world.clone());
    world.entity_tracker.update_all(&world);
    let packets = watcher.received().await?;
    assert_eq!(removals(&packets, traveller.entity_id()), 1);
    shutdown(&server).await;
    Ok(())
}

/// A teleport from a command task while a pass runs. The guard on the traveller's entry stops
/// the pass at the entity map, and the sleep gives it the time to get there.
#[tokio::test]
async fn a_teleport_while_a_pass_runs_is_not_lost() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut traveller = Client::join(&server, 1, Vector3::new(5.0, 100.0, 0.5));
    let range = f64::from(get_view_distance(&traveller.player).get()) * 16.0;
    let neighbour = Client::join(&server, 2, Vector3::new(5.0 + range - 2.0, 100.0, 0.5));
    send_chunk_of(neighbour.player.get_entity(), &traveller);
    world
        .entity_tracker
        .update_player_position(&traveller.player, &world);
    world.entity_tracker.update_all(&world);
    assert_eq!(
        spawns(&traveller.received().await?, neighbour.entity_id()),
        1
    );

    let tracked = world
        .entity_tracker
        .get_tracked_entity(traveller.entity_id())
        .ok_or("a tracked traveller")?;
    let guard = world
        .entity_tracker
        .entity_map
        .get_mut(&traveller.entity_id());
    std::thread::scope(|scope| {
        let pass = scope.spawn(|| world.entity_tracker.update_all(&world));
        std::thread::sleep(std::time::Duration::from_millis(300));
        // Like `request_teleport`: the position, then the mark. Out of range, same section.
        let target = Vector3::new(1.0, 100.0, 0.5);
        traveller.player.get_entity().set_pos(target);
        tracked.pos_dirty.store(true, Ordering::Release);
        drop(guard);
        pass.join().expect("the pass");
    });
    world.entity_tracker.update_all(&world);
    assert_eq!(
        removals(&traveller.received().await?, neighbour.entity_id()),
        1
    );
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
async fn a_push_between_two_updates_shortens_the_steps_around_it() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    end_tick(&world);
    let drawn = drawn_at(None, walker.entity_id(), &watcher.received().await?)?;

    let mut packets = Vec::new();
    for tick_number in 1..=6 {
        let pos = entity.pos.load();
        entity.set_pos(Vector3::new(pos.x + 0.1, pos.y, pos.z));
        if tick_number == 3 {
            entity.push_by(Vector3::new(0.05, 0.0, 0.0));
        }
        end_tick(&world);
        packets.extend(watcher.received().await?);
    }
    // Updates on the interval, at the push (`needsSync`), on the interval right after it and
    // on the next one, each a step of the ticks since the last.
    let steps = steps_of(&packets, walker.entity_id())?;
    assert_eq!(steps, vec![vec![2], vec![1], vec![1], vec![2]]);
    assert_close(
        drawn_at(drawn, walker.entity_id(), &packets)?,
        entity.pos.load(),
    );
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_living_entity_moves_in_steps_of_the_ticks_since_its_last_update() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let tracked = |entity_type: &'static EntityType, z: f64| {
        let pos = Vector3::new(0.5, 100.0, z);
        let entity = from_type(entity_type, pos, &world, Uuid::new_v4());
        world.entity_tracker.add_entity(&entity, &world);
        entity
    };
    let cow = tracked(&EntityType::COW, 3.5);
    let shulker = tracked(&EntityType::SHULKER, 6.5);
    let boat = tracked(&EntityType::OAK_BOAT, 9.5);
    world.entity_tracker.update_all(&world);
    // Vanilla `SteppedInterpolationTracker` has no step before its first update.
    let packets = watcher.received().await?;
    assert_eq!(
        steps_of(&packets, walker.entity_id())?,
        vec![Vec::<i32>::new()]
    );

    let player: Arc<dyn EntityBase> = walker.player.clone();
    let movers = [player, cow.clone(), shulker.clone(), boat.clone()];
    let mut packets = Vec::new();
    // A tick count both intervals divide.
    let ticks = PLAYER_INTERVAL * COW_INTERVAL;
    for _ in 0..ticks {
        for mover in &movers {
            let entity = mover.get_entity();
            let pos = entity.pos.load();
            entity.set_pos(Vector3::new(pos.x + 0.1, pos.y, pos.z));
        }
        world.entity_tracker.update_all(&world);
        packets.extend(watcher.received().await?);
    }
    // Each moves every `updateInterval` ticks, in one step of that many ticks.
    let stepped = |interval: usize| vec![vec![interval as i32]; ticks / interval];
    assert_eq!(
        steps_of(&packets, walker.entity_id())?,
        stepped(PLAYER_INTERVAL)
    );
    assert_eq!(
        steps_of(&packets, cow.get_entity().entity_id)?,
        stepped(COW_INTERVAL)
    );
    // Linear for a shulker (vanilla `Shulker.createInterpolationHandler`) and what is not living.
    for linear in [&shulker, &boat] {
        let moves = steps_of(&packets, linear.get_entity().entity_id)?;
        let interval = linear.get_entity().entity_type.update_interval as usize;
        assert_eq!(moves, vec![Vec::<i32>::new(); ticks / interval]);
    }
    let drawn = drawn_at(
        Some(Vector3::new(0.5, 100.0, 0.5)),
        walker.entity_id(),
        &packets,
    )?;
    assert_close(drawn, walker.player.get_entity().pos.load());
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_full_position_keeps_the_step_of_the_move() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, walker.entity_id(), &watcher.received().await?)?;

    // 8 blocks do not fit a delta, vanilla `VecDeltaCodec.isDeltaTooBig`; landing changes
    // the on ground flag. Both send the full position, with the step the delta would have.
    for land in [false, true] {
        let pos = entity.pos.load();
        entity.set_pos(Vector3::new(
            pos.x + if land { 0.2 } else { 8.0 },
            pos.y,
            pos.z,
        ));
        entity.on_ground.store(land, Relaxed);
        for _ in 0..PLAYER_INTERVAL {
            world.entity_tracker.update_all(&world);
        }
        let packets = watcher.received().await?;
        assert_eq!(count::<CEntityPositionSync>(&packets), 1);
        let interval = PLAYER_INTERVAL as i32;
        assert_eq!(
            steps_of(&packets, walker.entity_id())?,
            vec![vec![interval]]
        );
        drawn = drawn_at(drawn, walker.entity_id(), &packets)?;
        assert_close(drawn, entity.pos.load());
    }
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
    assert_eq!(steps_of(&packets, jumper.entity_id())?, vec![vec![1]]);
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

/// Moves `entity` to `y` for a tick, bounced off a slime block on the way when `bounce`.
fn fall_tick(entity: &Arc<dyn EntityBase>, y: f64, bounce: bool) {
    let base = entity.get_entity();
    let pos = base.pos.load();
    base.set_pos(Vector3::new(pos.x, y, pos.z));
    if bounce {
        base.velocity.store(Vector3::new(0.0, -0.5, 0.0));
        crate::block::bounce_entity_after_fall(entity.as_ref(), 1.0);
    }
}

#[tokio::test]
async fn a_bounce_between_two_updates_is_a_step_of_its_own() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut watcher = Client::join(&server, 1, Vector3::new(3.5, 100.0, 0.5));
    let cow = cow_at(&world, 0.5);
    world.entity_tracker.update_all(&world);
    let mut drawn = drawn_at(None, cow.get_entity().entity_id, &watcher.received().await?)?;

    let mut packets = Vec::new();
    for (y, bounce) in [(99.4, false), (98.6, true), (99.0, false), (99.3, false)] {
        fall_tick(&cow, y, bounce);
        world.entity_tracker.update_all(&world);
        packets.extend(watcher.received().await?);
    }
    // Vanilla `syncPosition`: the update after the bounce goes down to it and back up in a
    // step each, not past it in one.
    let steps = steps_of(&packets, cow.get_entity().entity_id)?;
    assert_eq!(steps, vec![vec![2, 1]]);
    drawn = drawn_at(drawn, cow.get_entity().entity_id, &packets)?;
    assert_close(drawn, Vector3::new(0.5, 99.0, 0.5));
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn only_a_landing_faster_than_gravity_is_a_bounce() -> TestResult {
    let (_folder, server, world) = world().await?;
    let cow = cow_at(&world, 0.5);
    let base = cow.get_entity();
    // A cow standing on a slime block lands at 0.0784 a tick, under its gravity of 0.08.
    for (fall, bounced) in [(-0.0784, false), (-0.5, true)] {
        base.velocity.store(Vector3::new(0.0, fall, 0.0));
        crate::block::bounce_entity_after_fall(cow.as_ref(), 1.0);
        assert_eq!(base.sync_position.swap(false, Relaxed), bounced);
    }
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_bounce_of_what_is_not_living_goes_out_at_once() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut watcher = Client::join(&server, 1, Vector3::new(3.5, 100.0, 0.5));
    let pos = Vector3::new(0.5, 100.0, 0.5);
    let boat = from_type(&EntityType::OAK_BOAT, pos, &world, Uuid::new_v4());
    world.entity_tracker.add_entity(&boat, &world);
    world.entity_tracker.update_all(&world);
    watcher.received().await?;

    let mut moved_at = Vec::new();
    for tick in 1..=6 {
        fall_tick(&boat, 100.0 - 0.1 * f64::from(tick), tick == 2);
        world.entity_tracker.update_all(&world);
        let moves = steps_of(&watcher.received().await?, boat.get_entity().entity_id)?;
        moved_at.extend(moves.iter().map(|_| tick));
    }
    // Vanilla `UpdateInterval.nextInterval`: the bounce goes out at once, the next update an
    // `updateInterval` after it.
    let interval = EntityType::OAK_BOAT.update_interval as i32;
    assert_eq!(moved_at, vec![2, 2 + interval]);
    shutdown(&server).await;
    Ok(())
}

#[test]
fn a_piston_push_after_a_bounce_moves_the_bounce_step_along() {
    // Vanilla `SteppedInterpolationTracker.updateTracking`: clients push the entity with the
    // piston themselves, so a step taken before the push moves with it.
    let mut tracker = SteppedInterpolationTracker {
        ticks_since_last_step: 0,
        tracked_steps: Vec::new(),
        predicted_delta: Vector3::default(),
    };
    let bounce = Vector3::new(0.5, 98.6, 0.5);
    tracker.update_tracking(bounce, true);
    let push = Vector3::new(0.0, 0.0, 0.5);
    tracker.apply_predicted_movement(push);
    let end = bounce + push;
    tracker.update_tracking(end, false);
    assert_eq!(tracker.take_path(end), vec![(bounce + push, 1), (end, 1)]);
}

#[tokio::test]
async fn a_mob_teleported_after_a_bounce_is_not_drawn_back_to_the_bounce() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut watcher = Client::join(&server, 1, Vector3::new(3.5, 100.0, 0.5));
    let cow = cow_at(&world, 0.5);
    let cow_id = cow.get_entity().entity_id;
    world.entity_tracker.update_all(&world);
    watcher.received().await?;

    fall_tick(&cow, 98.6, true);
    world.entity_tracker.update_all(&world);
    let target = Vector3::new(0.5, 100.0, 3.5);
    cow.teleport(target, None, None, world.clone());
    cow.get_entity()
        .set_pos(Vector3::new(target.x, target.y, target.z + 0.1));
    for _ in 1..COW_INTERVAL {
        world.entity_tracker.update_all(&world);
    }
    // The teleport went out at once, so the update after it is one step to where the cow
    // walked on, not back through the bounce.
    let packets = watcher.received().await?;
    let to_cow = COW_INTERVAL as i32 - 1;
    assert_eq!(steps_of(&packets, cow_id)?, vec![vec![], vec![to_cow]]);
    shutdown(&server).await;
    Ok(())
}

/// Bedrock compares a player's move with its base. On a vehicle the base rides along, so getting
/// off far from where it got on is no teleport.
#[tokio::test]
async fn a_riding_players_bedrock_base_moves_with_it() -> TestResult {
    let (_folder, server, world) = world().await?;
    let rider = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 100.0, 0.5),
        &EntityType::COW,
    ));
    world.entity_tracker.add_entity(&cow, &world);
    cow.get_entity()
        .add_passenger_silently(cow.clone(), rider.player.clone());
    world.entity_tracker.update_all(&world);

    let far = Vector3::new(20.5, 100.0, 0.5);
    cow.get_entity().set_pos(far);
    rider.player.get_entity().set_pos(far);
    world.entity_tracker.update_all(&world);
    let tracked = world
        .entity_tracker
        .get_tracked_entity(rider.entity_id())
        .ok_or("a tracked rider")?;
    assert_eq!(tracked.bedrock_pos.load(), tracked.entity.bedrock_pos());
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
    let locked = Arc::new(AtomicBool::new(false));
    let asked = locked.clone();
    let plugin = on_spawn_packet(&server, walker.entity_id(), move |_| {
        // For writing: a plugin may also remove a watcher, and whoever only reads the
        // watchers keeps that waiting too.
        asked.store(tracked.seen_by.try_write().is_err(), Relaxed);
    });

    viewer
        .player
        .get_entity()
        .set_pos(Vector3::new(5.5, 100.0, 0.5));
    world
        .entity_tracker
        .update_player_position(&viewer.player, &world);
    world.entity_tracker.update_all(&world);
    assert!(plugin.seen.load(Relaxed));
    assert!(
        !locked.load(Relaxed),
        "the watchers are locked while a plugin sees the spawn packet"
    );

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

    // The watcher was told that the old entity is gone after its spawn packet, and the
    // next pass spawns the new one.
    world.entity_tracker.update_all(&world);
    let drawn = drawn_at(None, walker.entity_id(), &viewer.received().await?)?;
    assert_close(drawn, entity.pos.load());
    shutdown(&server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entity_removed_while_its_spawn_packet_goes_out_is_not_left_drawn() -> TestResult {
    let (_folder, server, world) = world().await?;
    let cow = cow_at(&world, 0.5);
    let mut viewer = Client::join(&server, 1, Vector3::new(5.5, 100.0, 0.5));
    // A plugin removes the cow when it sees its spawn packet.
    let removed = cow.clone();
    let plugin = on_spawn_packet(&server, cow.get_entity().entity_id, move |server| {
        let world = server.worlds.load()[0].clone();
        world.entity_tracker.remove_entity(removed.as_ref(), &world);
    });

    world.entity_tracker.update_all(&world);
    assert!(plugin.seen.load(Relaxed));
    // The removal went out ahead of the spawn packet, so the player is told once more.
    let packets = viewer.received().await?;
    assert!(drawn_at(None, cow.get_entity().entity_id, &packets)?.is_none());

    // A pass that began before an entity was removed still holds it. It pairs nobody.
    let late = cow_at(&world, 2.5);
    let late_id = late.get_entity().entity_id;
    let held = world
        .entity_tracker
        .get_tracked_entity(late_id)
        .ok_or("the cow is tracked")?;
    world.entity_tracker.remove_entity(late.as_ref(), &world);
    viewer.received().await?;
    held.update_players(std::slice::from_ref(&viewer.player), &world);
    assert_eq!(spawns(&viewer.received().await?, late_id), 0);
    shutdown(&server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_entity_is_spawned_ahead_of_the_movement_a_pass_sends_for_it() -> TestResult {
    let (_folder, server, world) = world().await?;
    let mut viewer = Client::join(&server, 1, Vector3::new(5.5, 100.0, 0.5));
    world.entity_tracker.update_all(&world);
    viewer.received().await?;
    let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 100.0, 0.5),
        &EntityType::COW,
    ));
    // A pass reaches the cow while its first watchers are told of it.
    let moved = cow.clone();
    let plugin = on_spawn_packet(&server, cow.get_entity().entity_id, move |server| {
        let world = server.worlds.load()[0].clone();
        let cow = moved.get_entity();
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(cow.entity_id) {
            cow.set_pos(Vector3::new(0.5, 100.0, 1.5));
            tracked.send_changes(&world);
        }
    });

    world.entity_tracker.add_entity(&cow, &world);
    assert!(plugin.seen.load(Relaxed));
    // The pass sent nothing for the cow while it was being spawned, so the step follows.
    world.entity_tracker.update_all(&world);
    let packets = viewer.received().await?;
    let cow = cow.get_entity();
    assert_close(drawn_at(None, cow.entity_id, &packets)?, cow.pos.load());
    shutdown(&server).await;
    Ok(())
}

/// Stands in for a player that joins on another thread while a pass sends for the walker.
struct JoinsMidPass {
    walker: i32,
    runtime: tokio::runtime::Handle,
    joining: AtomicBool,
    /// The player, and how many entities it was sent before the pass was over.
    joined: std::sync::Mutex<Option<(Client, usize)>>,
}
impl EventRwHandler<PacketSentEvent> for JoinsMidPass {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        // The walker's own copy of its metadata is queued right after its movement.
        if event.packet_id == id::<CSetEntityMetadata>()
            && event.player.entity_id() == self.walker
            && !self.joining.swap(true, Relaxed)
        {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let _runtime = self.runtime.enter();
                    let mut client = Client::join(server, 3, Vector3::new(2.5, 100.0, 0.5));
                    let spawned = self
                        .runtime
                        .block_on(client.received())
                        .map_or(0, |packets| count::<CSpawnEntity>(&packets));
                    *self
                        .joined
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some((client, spawned));
                });
            });
        }
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_player_who_joins_during_a_pass_is_spawned_after_it() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let entity = walker.player.get_entity();
    world.entity_tracker.update_all(&world);
    let plugin = Arc::new(JoinsMidPass {
        walker: walker.entity_id(),
        runtime: tokio::runtime::Handle::current(),
        joining: AtomicBool::new(false),
        joined: std::sync::Mutex::new(None),
    });
    server
        .plugin_manager
        .register_blocking(plugin.clone(), EventPriority::Normal, None);

    entity.set_pos(Vector3::new(1.5, 100.0, 0.5));
    entity.set_sneaking(true);
    world.entity_tracker.update_all(&world);
    let (mut joined, spawned_mid_pass) = plugin
        .joined
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .ok_or("the walker's metadata went out")?;
    // The pass was still sending: what it had collected for the others would have
    // followed the spawn packets of a player paired on the spot.
    assert_eq!(spawned_mid_pass, 0);

    world.entity_tracker.update_all(&world);
    let packets = joined.received().await?;
    for seen in [&walker, &watcher] {
        let drawn = drawn_at(None, seen.entity_id(), &packets)?;
        assert_close(drawn, seen.player.get_entity().pos.load());
    }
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
    world.entity_tracker.update_all(&world);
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

struct SeesVelocity;
impl EventRoHandler<PlayerVelocityEvent> for SeesVelocity {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a PlayerVelocityEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn watchers_get_the_velocity_of_every_pushed_player_once() -> TestResult {
    let (_folder, server, world) = world().await?;
    // Uneven gaps, so no player's pushes cancel out.
    let pushed: Vec<Client> = [0.0, 0.2, 0.5, 0.9, 1.0, 1.35]
        .into_iter()
        .zip(1..)
        .map(|(x, id)| Client::join(&server, id, Vector3::new(0.5 + x, 100.0, 0.5)))
        .collect();
    let mut watcher = Client::join(&server, 7, Vector3::new(8.5, 100.0, 0.5));
    let players = world.players.load_full();
    world.entity_tracker.update_all(&world);
    watcher.received().await?;
    let mut pushed: Vec<i32> = pushed.iter().map(Client::entity_id).collect();
    pushed.sort_unstable();

    // On all threads, then for a plugin that wants `PlayerVelocityEvent` in list order.
    for with_plugin in [false, true] {
        if with_plugin {
            server.plugin_manager.register_nonblocking(
                Arc::new(SeesVelocity),
                EventPriority::Normal,
                None,
            );
        }
        for player in players.iter() {
            player.push_entities();
        }
        world.send_velocity_changes(&players, &server);
        // Whose velocity each packet carries.
        let mut told: Vec<i32> = watcher
            .received()
            .await?
            .iter()
            .filter(|packet| packet.id == id::<CEntityVelocity>())
            .filter_map(|packet| (&packet.payload[..]).get_var_int().ok())
            .map(|entity_id| entity_id.0)
            .collect();
        told.sort_unstable();
        assert_eq!(told, pushed);
    }
    shutdown(&server).await;
    Ok(())
}

#[tokio::test]
async fn a_new_watcher_is_shown_what_a_player_holds() -> TestResult {
    shown_what_a_player_holds(false).await
}

#[tokio::test]
async fn a_new_watcher_is_shown_what_a_player_holds_while_its_equipment_is_locked() -> TestResult {
    shown_what_a_player_holds(true).await
}

/// `equipment_locked` stands in for a command or a plugin that holds the holder's equipment
/// while the pass pairs the watcher.
async fn shown_what_a_player_holds(equipment_locked: bool) -> TestResult {
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;

    let (_folder, server, world) = world().await?;
    let holder = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    holder
        .player
        .inventory
        .set_held_item(ItemStack::new(1, &Item::DIAMOND_SWORD));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let held = equipment_locked.then(|| holder.player.inventory.entity_equipment.lock());
    world.entity_tracker.update_all(&world);
    drop(held);

    let packets = watcher.received().await?;
    let spawned = packets
        .iter()
        .position(|packet| spawns_entity(packet.id, &packet.payload, holder.entity_id()))
        .ok_or("the holder is spawned for the watcher")?;
    // The client drops equipment of an entity it was not sent yet.
    let shown = packets[spawned..].iter().any(|packet| {
        let mut payload = &packet.payload[..];
        packet.id == id::<CSetEquipment>()
            && CSetEquipment::read(&mut payload, &CURRENT_MC_VERSION).is_ok_and(|packet| {
                packet.entity_id.0 == holder.entity_id()
                    && packet.equipment.iter().any(|(slot, item)| {
                        *slot == EquipmentSlot::MAIN_HAND.discriminant()
                            && item.0.item.id == Item::DIAMOND_SWORD.id
                    })
            })
    });
    assert!(shown, "the watcher was not sent the holder's main hand");
    shutdown(&server).await;
    Ok(())
}

/// Stands in for a command or a plugin that teleports `entity` from a thread that is not
/// ticking, while the thread of a pass holds the entity's last step for its watchers.
fn teleported_mid_pass(world: &Arc<World>, entity: &Arc<dyn EntityBase>, target: Vector3<f64>) {
    let tracked = world
        .entity_tracker
        .get_tracked_entity(entity.get_entity().entity_id)
        .expect("a tracked entity");
    let players = world.players.load();
    let sink = PacketSink::new(&players, &world.spare_runs);
    let runs = sink.collect();
    // As many passes as its update interval, so the step goes out in one of them.
    for _ in 0..tracked.update_interval.max(1) {
        tracked.send_changes(world);
    }
    std::thread::scope(|scope| {
        scope.spawn(|| entity.teleport(target, None, None, world.clone()));
    });
    drop(runs);
}

#[tokio::test]
async fn an_entity_teleported_while_a_pass_holds_its_step_is_drawn_where_it_is() -> TestResult {
    let (_folder, server, world) = world().await?;
    let walker = Client::join(&server, 1, Vector3::new(0.5, 100.0, 0.5));
    let mut watcher = Client::join(&server, 2, Vector3::new(3.5, 100.0, 0.5));
    let cow = cow_at(&world, 0.5);
    let player: Arc<dyn EntityBase> = walker.player.clone();
    world.entity_tracker.update_all(&world);
    let spawned = watcher.received().await?;

    for entity in [cow, player] {
        let base = entity.get_entity();
        let drawn = drawn_at(None, base.entity_id, &spawned)?;
        assert_close(drawn, base.pos.load());
        base.set_pos(Vector3::new(0.75, 100.0, 0.5));
        let target = Vector3::new(0.5, 100.0, 3.5);
        teleported_mid_pass(&world, &entity, target);
        // Enough passes for an update of either.
        for _ in 0..PLAYER_INTERVAL * COW_INTERVAL {
            world.entity_tracker.update_all(&world);
        }
        let drawn = drawn_at(drawn, base.entity_id, &watcher.received().await?)?;
        assert_close(drawn, target);
    }
    shutdown(&server).await;
    Ok(())
}
