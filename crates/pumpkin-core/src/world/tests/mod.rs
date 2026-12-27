mod late_peaceful_tests;
mod tnt_bench;

#[tokio::test]
async fn gateway_result_only_completes_the_original_use() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::{
        block::entities::end_gateway::EndGatewayBlockEntity,
        entity::{EntityBase, ai::test_support, r#type::from_type},
        world::portal::PortalType,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::atomic::Ordering;

    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let entry = BlockPos::new(2, 64, 2);
    let exit = entry.add(6, 0, 0);
    world
        .level
        .loaded_chunks
        .insert(entry.chunk_position(), ChunkData::empty_sync(0, 0));
    world.set_block_state(
        &entry,
        Block::END_GATEWAY.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let gateway = Arc::new(EndGatewayBlockEntity::new(entry));
    gateway.set_exit_position(exit, true);
    world.add_block_entity(gateway);
    let cow = from_type(&EntityType::COW, entry.to_f64(), &world, Uuid::new_v4());
    assert!(world.add_entity_silent(cow.clone()));
    let entity = cow.get_entity();
    let enter = |caller: &dyn EntityBase| {
        let entity = caller.get_entity();
        entity.portal_cooldown.store(0, Ordering::Relaxed);
        assert!(entity.try_use_portal(caller, world.clone(), entry, PortalType::EndGateway));
        entity.base_tick(caller);
    };
    let wait_for_exit = async || {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while world.pending_portal_teleports.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
    };
    enter(cow.as_ref());
    wait_for_exit().await?;
    entity.base_tick(cow.as_ref());
    world.drain_pending_portal_teleports();
    assert_eq!(entity.pos.load(), exit.to_f64());

    cow.teleport(entry.to_f64(), None, None, world.clone());
    enter(cow.as_ref());
    wait_for_exit().await?;
    let other = entry.add(0, 0, 5).to_f64();
    cow.teleport(other, None, None, world.clone());
    world.drain_pending_portal_teleports();
    assert_eq!(entity.pos.load(), other);

    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Gateway")?;
    player.get_entity().set_pos(entry.to_f64());
    enter(player.as_ref());
    wait_for_exit().await?;
    player.request_teleport(other, 0.0, 0.0);
    world.drain_pending_portal_teleports();
    assert_eq!(player.position(), other);

    // An old pearl result must not release a newer use of the same gateway.
    let pearl = from_type(
        &EntityType::ENDER_PEARL,
        entry.to_f64(),
        &world,
        Uuid::new_v4(),
    );
    assert!(world.add_entity_silent(pearl.clone()));
    enter(pearl.as_ref());
    wait_for_exit().await?;
    let stale = world.pending_portal_teleports.pop().ok_or("missing exit")?;
    enter(pearl.as_ref());
    wait_for_exit().await?;
    let latest = world
        .pending_portal_teleports
        .pop()
        .ok_or("missing second exit")?;
    world.pending_portal_teleports.push(stale);
    world.drain_pending_portal_teleports();
    assert_eq!(pearl.get_entity().pos.load(), entry.to_f64());
    world.pending_portal_teleports.push(latest);
    world.drain_pending_portal_teleports();
    assert_eq!(pearl.get_entity().pos.load(), exit.to_f64());
    Ok(())
}

#[test]
fn will_tick_this_tick_sees_only_ticks_not_run_yet() {
    // Vanilla `willTickThisTick`: ticks of this tick that haven't run, not the ones that
    // already did.
    let tick = |x| pumpkin_world::tick::OrderedTick {
        trigger_tick: 1,
        priority: pumpkin_world::tick::TickPriority::Normal,
        sub_tick_order: 0,
        position: BlockPos::new(x, 0, 0),
        value: &Block::REPEATER,
    };
    let pos = |x| BlockPos::new(x, 0, 0);
    let repeater = Block::REPEATER.id;
    let mut buffer = vec![tick(1), tick(2), tick(3)];
    let mut this_tick = super::BlockTicksThisTick::default();
    this_tick.start(&mut buffer);
    assert!(this_tick.contains(pos(1), repeater));
    assert_eq!(this_tick.next().map(|t| t.0), Some(pos(1)));
    assert!(!this_tick.contains(pos(1), repeater));
    assert!(this_tick.contains(pos(2), repeater));
    assert!(!this_tick.contains(pos(2), Block::OBSERVER.id));
    assert_eq!(this_tick.next().map(|t| t.0), Some(pos(2)));
    assert!(!this_tick.contains(pos(2), repeater));
    assert!(this_tick.contains(pos(3), repeater));
    this_tick.finish(&mut buffer);
    assert!(!this_tick.contains(pos(3), repeater));
    assert_eq!(buffer.len(), 3);
}

use crate::test_support::TestServer;
use pumpkin_data::{
    Block,
    block_properties::{
        BedPart, ChestLikeProperties, ChestType, HorizontalFacing,
        WhiteBedLikeProperties as BedProperties,
    },
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{
    chunk::{ChunkData, format::anvil::SingleChunkDataSerializer, io::Dirtiable},
    world::BlockFlags,
};
use uuid::Uuid;

use super::{
    NaturalSpawnChunkCache, bedrock_block_breaking_rate, bedrock_chest_block_actor,
    merge_entity_records, natural_spawn_chunk_count, spawn_list_for_tick,
};

use crate::{
    plugin::{
        BoxFuture, EventRwHandler,
        api::events::entity::entity_spawn::EntitySpawnEvent,
        block::{block_drop_item::BlockDropItemEvent, block_physics::BlockPhysicsEvent},
        player::{inventory_close::InventoryCloseEvent, inventory_interact::InventoryClickEvent},
        server::packet::PacketSentEvent,
    },
    server::Server,
};
use pumpkin_data::{packet::clientbound::play::SOUND, sound::Sound};
use pumpkin_protocol::ser::NetworkReadExt;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn interrupted_join_transfer_releases_both_worlds_during_a_save()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::chunk::ChunkData;
    use std::{sync::atomic::Ordering, time::Duration};

    let server = TestServer::new();
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let destination = {
        let _runtime = server.runtime.enter();
        server.try_create_world_with_seed("arena".into(), Dimension::OVERWORLD, None)?
    };
    let pos = BlockPos::new(2, 64, 2);
    destination
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let (player, _peer) = test_support::java_sound_recipient(&server, &source, "Transfer")?;
    let client = player.client.java().ok_or("expected Java client")?;
    client.spawn_pending.store(true, Ordering::Release);
    super::chunker::update_position(&player);
    let center = player.watched_section.load().center;
    assert!(source.level.is_chunk_watched(&center));

    let _save = source.dimension_data_save_lock.lock().await;
    let spawn = async {
        client.close();
        player
            .teleport_world(destination.clone(), pos.to_f64(), None, None)
            .await;
        false
    };
    tokio::time::timeout(Duration::from_secs(7), async {
        client.progress_with_spawn(&player, &server, spawn).await;
        player.remove().await;
    })
    .await?;
    assert!(Arc::ptr_eq(&player.world(), &destination));
    assert!(!source.level.is_chunk_watched(&center));
    let id = player.gameprofile.id;
    for world in [source.as_ref(), destination.as_ref()] {
        assert!(world.get_online_player_by_uuid(id).is_none());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_login_skips_a_departed_player_from_its_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    use super::World;
    use crate::entity::ai::test_support;
    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CPlayerInfoUpdate, CRemovePlayerInfo},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };

    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (departing, _departing_peer) =
        test_support::java_sound_recipient(&server, &world, "Departing")?;
    let (remaining, _remaining_peer) =
        test_support::java_sound_recipient(&server, &world, "Remaining")?;
    let (joining, peer) = test_support::java_sound_recipient(&server, &world, "Joining")?;
    let client = joining.client.java().ok_or("missing Java client")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

    let snapshot = [departing.clone(), remaining.clone()];
    assert!(world.remove_player(&departing, true).await.is_some());
    World::enqueue_java_player_list_snapshot(&server, client, &snapshot, false);
    let marker = 1234;
    assert!(client.try_send_packet(&CKeepAlive::new(marker)));
    let packets =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker)
            .await?;

    let remove_id = CRemovePlayerInfo::to_id(CURRENT_MC_VERSION);
    let add_id = CPlayerInfoUpdate::to_id(CURRENT_MC_VERSION);
    let mut list_packets = packets
        .iter()
        .filter(|packet| packet.id == remove_id || packet.id == add_id);
    let removal = list_packets.next().ok_or("missing removal")?;
    assert_eq!(removal.id, remove_id);
    let mut removal = removal.payload.as_ref();
    assert_eq!(removal.get_var_int()?.0, 1);
    assert_eq!(removal.get_uuid()?, departing.gameprofile.id);
    let addition = list_packets.next().ok_or("missing login snapshot")?;
    assert_eq!(addition.id, add_id);
    let mut addition = addition.payload.as_ref();
    let _flags = addition.get_u8()?;
    assert_eq!(addition.get_var_int()?.0, 1);
    assert_eq!(addition.get_uuid()?, remaining.gameprofile.id);
    assert!(list_packets.next().is_none());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tab_list_cleanup_keeps_a_reconnected_players_entry()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CRemovePlayerInfo},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };
    use pumpkin_util::{GameMode, math::vector3::Vector3};

    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
    let java = viewer.client.java().ok_or("missing Java client")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

    let spawn_player = || {
        server.spawn_simulated_player_with_persistence(
            &world,
            "Reconnect",
            Vector3::new(0.0, 64.0, 0.0),
            GameMode::Survival,
            true,
        )
    };
    let previous = spawn_player().await?;
    assert!(
        world
            .remove_player(previous.player(), false)
            .await
            .is_some()
    );
    let successor = spawn_player().await?;
    assert_eq!(
        previous.player().gameprofile.id,
        successor.player().gameprofile.id
    );
    world.broadcast_player_list_removal(previous.player());

    let marker = 2468;
    assert!(java.try_send_packet(&CKeepAlive::new(marker)));
    let packets =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker)
            .await?;
    let remove_id = CRemovePlayerInfo::to_id(CURRENT_MC_VERSION);
    assert!(!packets.iter().any(|packet| packet.id == remove_id));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_login_skips_a_departed_player_from_its_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    use super::{CPlayerList, World};
    use crate::{
        entity::player::Player,
        net::{
            ClientPlatform, GameProfile, PlayerConfig,
            bedrock::nethernet::{test_client, test_packets},
        },
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{codec::var_uint::VarUInt, packet::Packet, serial::PacketRead};
    use pumpkin_util::GameMode;

    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut players = Vec::new();
    for name in ["Departing", "Joining"] {
        let client = test_client(&server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: Uuid::new_v4(),
                name: name.into(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        assert!(server.admit_player(&world, &player));
        players.push((client, player));
    }
    let [(_, departing), (client, _)] = players.as_slice() else {
        return Err("expected two Bedrock players".into());
    };
    server.initialize_scoreboard(departing);

    let id = departing.gameprofile.id;
    let list_actions = |packets: Vec<bytes::Bytes>| {
        packets
            .into_iter()
            .filter_map(|packet| {
                let mut payload = packet.as_ref();
                if VarUInt::read(&mut payload).ok()?.0 as i32 != CPlayerList::PACKET_ID {
                    return None;
                }
                let _count = VarUInt::read(&mut payload).ok()?;
                let (action, entry) = CPlayerList::read_entry_key(&mut payload)?;
                (entry == id).then_some(action)
            })
            .collect::<Vec<_>>()
    };

    let snapshot = departing.bedrock_player_list();
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_ADD]
    );

    departing.set_tab_list_listed(false);
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
    let hidden = departing.bedrock_tab_list_update();
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_REMOVE]
    );
    departing.set_tab_list_listed(true);
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &hidden);
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_ADD]
    );

    assert!(world.remove_player(departing, true).await.is_some());
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_REMOVE]
    );
    Ok(())
}

#[derive(Default)]
struct TogglePitches(Mutex<Vec<u32>>);

impl EventRwHandler<PacketSentEvent> for TogglePitches {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            let mut payload = event.payload.as_ref();
            if event.packet_id == SOUND.0
                && let Ok(id) = payload.get_var_int()
                && [
                    Sound::BlockWoodenDoorOpen,
                    Sound::BlockWoodenTrapdoorOpen,
                    Sound::BlockFenceGateOpen,
                ]
                .iter()
                .any(|sound| id.0 == i32::from(*sound as u16) + 1)
                && payload.get_var_int().is_ok()
                // Three i32 position fields and one f32 volume precede the pitch.
                && let Some(pitch) = payload.get(16..20)
                && let Ok(bytes) = <[u8; 4]>::try_from(pitch)
            {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(u32::from_be_bytes(bytes));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wind_burst_block_toggles_draw_from_the_world_random()
-> Result<(), Box<dyn std::error::Error>> {
    use super::{BlockFlags, BlockInteraction, Explosion, LegacyRand};
    use crate::{
        entity::{EntityBase, ai::test_support},
        plugin::EventPriority,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::random::RandomImpl;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, mut peer) = test_support::java_sound_recipient(&server, &world, "WindSoundTest")?;
    player
        .get_entity()
        .set_pos(pumpkin_util::math::vector3::Vector3::new(8.5, 64.0, 8.5));
    let pitches = Arc::new(TogglePitches::default());
    server
        .plugin_manager
        .register_blocking(pitches.clone(), EventPriority::Normal, None);
    let mut expected = LegacyRand::from_seed(19);
    *world
        .random
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = LegacyRand::from_seed(19);
    let next_draw = || {
        world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_f32()
            .to_bits()
    };
    let position = BlockPos::new(0, 64, 0);
    world.level.loaded_chunks.insert(
        position.chunk_position(),
        pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
    );
    let trigger = Explosion::new(
        3.0,
        position.to_centered_f64(),
        BlockInteraction::TriggerBlock,
    );
    let keep = Explosion::new(3.0, position.to_centered_f64(), BlockInteraction::Keep);

    for block in [
        &Block::OAK_DOOR,
        &Block::OAK_TRAPDOOR,
        &Block::OAK_FENCE_GATE,
    ] {
        let initial = block.default_state.id;
        world.set_block_state(&position, initial, BlockFlags::empty());
        world
            .block_registry
            .explode(block, &world, &position, &keep);
        assert_eq!(world.get_block_state_id(&position), initial);
        assert_eq!(next_draw(), expected.next_f32().to_bits());

        world
            .block_registry
            .explode(block, &world, &position, &trigger);
        assert_ne!(world.get_block_state_id(&position), initial);
        test_support::wait_for_java_packets(&player, &mut peer).await?;
        let pitch = expected.next_f32() * 0.1 + 0.9;
        assert_eq!(
            std::mem::take(
                &mut *pitches
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            ),
            [pitch.to_bits()],
        );
        assert_eq!(next_draw(), expected.next_f32().to_bits());
    }
    server.stop();
    server.shutdown().await;
    Ok(())
}

fn force_test_chunk(world: &super::World) {
    let chunk = Vector2::new(0, 0);
    world.level.loaded_chunks.insert(
        chunk,
        pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
    );
    world
        .forced_chunks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(chunk);
}

#[tokio::test]
async fn breeze_wind_charge_bursts_only_above_the_flight_limit()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let limit = Vector3::new(8.5, f64::from(world.get_top_y() + 30), 8.5);
    let spawn = || {
        from_type(
            &EntityType::BREEZE_WIND_CHARGE,
            limit,
            &world,
            Uuid::new_v4(),
        )
    };
    let unloaded = spawn();
    unloaded.tick(unloaded.as_ref(), &server);
    assert!(unloaded.get_entity().is_removed());

    force_test_chunk(&world);
    let charge = spawn();
    charge
        .get_entity()
        .set_velocity(Vector3::new(0.0, 1.0, 0.0));
    charge.tick(charge.as_ref(), &server);
    assert!(!charge.get_entity().is_removed());

    // A second move would put the cow outside the burst radius.
    charge
        .get_entity()
        .set_velocity(Vector3::new(0.0, 8.0, 0.0));
    let target = from_type(
        &EntityType::COW,
        limit.add_raw(2.0, 1.0, 0.0),
        &world,
        Uuid::new_v4(),
    );
    world.add_entity_silent(target.clone());
    charge.tick(charge.as_ref(), &server);
    assert!(charge.get_entity().is_removed());
    assert!(target.get_entity().velocity.load().x > 0.0);
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn mounted_wither_ticks_in_peaceful_only_if_its_vehicle_goes_first()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, ai::test_support, boss::wither::WitherEntity, r#type::from_type,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::{Difficulty, math::vector3::Vector3};
    use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    let position = Vector3::new(8.5, 194.0, 8.5);

    for vehicle_first in [true, false] {
        world.set_difficulty(Difficulty::Normal);
        let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
        let wither = WitherEntity::new(Entity::new(world.clone(), position, &EntityType::WITHER));
        wither.set_invulnerable_ticks(1);
        let passenger: Arc<dyn EntityBase> = wither.clone();
        let entrants = if vehicle_first {
            [&boat, &passenger]
        } else {
            [&passenger, &boat]
        };
        for entrant in entrants {
            assert!(world.spawn_entity(entrant.clone()));
        }
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), passenger)
        );

        world.set_difficulty(Difficulty::Peaceful);
        server.tick();

        let base = wither.get_entity();
        assert_eq!(
            wither.get_invulnerable_ticks(),
            i32::from(!vehicle_first),
            "the Wither should finish charging only when its vehicle ticks first"
        );
        assert_eq!(
            base.tick_count.load(Relaxed),
            if vehicle_first { 2 } else { 1 }
        );
        assert!(world.get_entity_by_id(base.entity_id).is_none());
        world.remove_entity(boat.as_ref());
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn passenger_of_a_player_ticks_once_with_or_without_a_root_vehicle()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;
    use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    let position = Vector3::new(8.5, 194.0, 8.5);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Notch")?;
    player.get_entity().set_pos(position);
    let player_vehicle: Arc<dyn EntityBase> = player.clone();
    let passenger = from_type(&EntityType::MARKER, position, &world, Uuid::new_v4());
    assert!(world.spawn_entity(passenger.clone()));
    assert!(
        player
            .get_entity()
            .add_passenger(player_vehicle.clone(), passenger.clone())
    );

    server.tick();
    assert_eq!(passenger.get_entity().tick_count.load(Relaxed), 1);

    let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
    assert!(world.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player_vehicle)
    );
    server.tick();
    assert_eq!(passenger.get_entity().tick_count.load(Relaxed), 2);

    server.shutdown().await;
    Ok(())
}

fn record(uuid: Option<Uuid>, id: &str) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", id.to_string());
    if let Some(uuid) = uuid {
        nbt.put_uuid("UUID", uuid);
    }
    nbt
}

fn ids(data: &[NbtCompound]) -> Vec<&str> {
    data.iter()
        .filter_map(|record| record.get_string("id"))
        .collect()
}

fn block_record(id: &str, pos: BlockPos) -> NbtCompound {
    let mut nbt = record(None, id);
    nbt.put_int("x", pos.0.x);
    nbt.put_int("y", pos.0.y);
    nbt.put_int("z", pos.0.z);
    nbt
}

fn load_test_chunk(world: &super::World, position: BlockPos) -> Arc<ChunkData> {
    let pos = position.chunk_position();
    let chunk = ChunkData::empty_sync(pos.x, pos.y);
    world.level.loaded_chunks.insert(pos, chunk.clone());
    chunk
}

fn pending_record(chunk: &ChunkData, position: BlockPos) -> Option<NbtCompound> {
    chunk
        .pending_block_entities
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&position)
        .cloned()
}

#[tokio::test]
async fn block_loot_does_not_copy_a_replacement_inventory() -> Result<(), Box<dyn std::error::Error>>
{
    use super::loot::{BrokenBlock, LootContextParameters};
    use pumpkin_data::{data_component_impl::ContainerImpl, item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let params = LootContextParameters {
        world: Some(&world),
        position: Some(pos.to_f64()),
        broken_block: Some(BrokenBlock {
            position: pos,
            entity: None,
        }),
        ..Default::default()
    };
    // A neighbor callback installed a shulker before the old block rolled its loot.
    world.set_block_state(
        &pos,
        Block::SHULKER_BOX.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let inventory = world
        .get_block_entity(&pos)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing shulker")?;
    inventory.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
    let drops = crate::block::collect_loot(&world, &Block::DIRT, &pos, &params);
    let dirt = drops.first().ok_or("missing dirt drop")?;
    assert!(dirt.get_data_component::<ContainerImpl>().is_none());
    assert!(super::loot::evaluate_predicate_value(
        &serde_json::json!({
            "type": "location_check",
            "predicate": { "block": { "blocks": "minecraft:shulker_box", "nbt": {} } }
        }),
        &params,
    ));
    let drops = crate::block::collect_loot(
        &world,
        &Block::SHULKER_BOX,
        &pos,
        &LootContextParameters::default(),
    );
    let stack = drops.first().ok_or("missing shulker drop")?;
    let contents = stack
        .get_data_component::<ContainerImpl>()
        .ok_or("missing inventory")?;
    let [(slot, item)] = contents.items.as_slice() else {
        return Err("expected one occupied shulker slot".into());
    };
    assert_eq!(
        (*slot, item.get_item(), item.item_count),
        (0, &Item::DIAMOND, 3)
    );
    let pot = pos.east();
    let mut props =
        pumpkin_data::block_properties::DecoratedPotLikeProperties::default(&Block::DECORATED_POT);
    props.cracked = true;
    let cracked = props.to_state_id(&Block::DECORATED_POT);
    world.set_block_state(&pot, cracked, BlockFlags::NOTIFY_ALL);
    let entity = world.get_live_block_entity(&pot).ok_or("missing pot")?;
    let pot_entity = entity
        .as_any()
        .downcast_ref::<crate::block::entities::decorated_pot::DecoratedPotBlockEntity>()
        .unwrap();
    pot_entity.decorations.lock().unwrap().front =
        Some(ItemStack::new(1, &Item::FLOW_POTTERY_SHERD));
    for position in [None, Some(pos.to_f64())] {
        let context = LootContextParameters {
            position,
            block_state: Some(cracked.to_state()),
            ..Default::default()
        };
        let sherds = crate::block::collect_loot(&world, &Block::DECORATED_POT, &pot, &context);
        assert_eq!(
            sherds.first().map(ItemStack::get_item),
            Some(&Item::FLOW_POTTERY_SHERD)
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_workstation_does_not_inherit_tickets() -> Result<(), Box<dyn std::error::Error>>
{
    use pumpkin_data::dimension::Dimension;
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let station = Block::BARREL.default_state.id;
    let flags = BlockFlags::UPDATE_KNOWN_SHAPE;
    let claim = || world.portal_poi.lock().unwrap().acquire_ticket(&pos);
    world.set_block_state(&pos, station, flags);
    assert!(claim());
    let mut open = pumpkin_data::block_properties::BarrelLikeProperties::from_state_id(station);
    open.open = true;
    world.set_block_state(&pos, open.to_state_id(&Block::BARREL), flags);
    assert!(!claim());
    // Pause the removal before its callbacks, then let a second writer replace the barrel.
    let air = Block::AIR.default_state.id;
    let change = world
        .write_block_state_if(&pos, air, flags, |_| true)
        .unwrap();
    // Inject the stale claim seen when placement wins the index lock before removal.
    world
        .portal_poi
        .lock()
        .unwrap()
        .add_poi(pos, pumpkin_data::poi_type::PoiType::Fisherman);
    assert!(claim());
    world.set_block_state(&pos, station, flags);
    assert!(claim(), "replacement inherited an exhausted ticket");
    world.on_block_state_set(&pos, change, air, flags);
    assert_eq!(
        world.portal_poi.lock().unwrap().get_type(&pos),
        Some(pumpkin_data::poi_type::PoiType::Fisherman)
    );
    assert!(!claim());
    // A signal reader saw the barrel before a concurrent removal.
    let state = world.get_block_state(&pos);
    world.remove_block_entity(&pos);
    assert!(
        crate::block::container_comparator_output(&crate::block::GetComparatorOutputArgs {
            world: &world,
            block: &Block::BARREL,
            state,
            position: &pos,
            direction: pumpkin_data::BlockDirection::West,
        })
        .is_none()
    );
    assert!(world.get_live_block_entity(&pos).is_none());
    server.shutdown().await;
    Ok(())
}

struct PlaceStoneOnDrop {
    clear: bool,
}

impl EventRwHandler<BlockDropItemEvent> for PlaceStoneOnDrop {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockDropItemEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            assert_eq!(
                event
                    .world
                    .portal_poi
                    .lock()
                    .unwrap()
                    .get_type(&event.block_pos),
                None
            );
            assert_eq!(
                event
                    .world
                    .unsent_block_changes
                    .lock()
                    .unwrap()
                    .get(&event.block_pos),
                Some(&Block::AIR.default_state.id)
            );
            event.world.set_block_state(
                &event.block_pos,
                Block::STONE.default_state.id,
                if self.clear {
                    BlockFlags::NOTIFY_ALL
                } else {
                    BlockFlags::UPDATE_KNOWN_SHAPE
                },
            );
            if self.clear {
                event.world.set_block_state(
                    &event.block_pos,
                    Block::AIR.default_state.id,
                    BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn natural_break_updates_bell_poi_before_drop_listener()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::{dimension::Dimension, poi_type::PoiType};
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    world.set_block_state(
        &pos.down(),
        Block::STONE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    world.set_block_state(&pos, Block::BELL.default_state.id, BlockFlags::NOTIFY_ALL);
    let poi = || world.portal_poi.lock().unwrap().get_type(&pos);
    assert_eq!(poi(), Some(PoiType::Meeting));
    server.plugin_manager.register_blocking(
        Arc::new(PlaceStoneOnDrop { clear: false }),
        crate::plugin::EventPriority::Normal,
        None,
    );
    world.unsent_block_changes.lock().unwrap().clear();
    assert!(world.break_block_naturally(
        &pos,
        Some(ItemStack::new(1, &Item::IRON_PICKAXE)),
        false,
        BlockFlags::NOTIFY_ALL
    ));
    assert_eq!(world.get_block(&pos), &Block::STONE);
    assert_eq!(
        world.unsent_block_changes.lock().unwrap().get(&pos),
        Some(&Block::STONE.default_state.id)
    );
    assert_eq!(poi(), None);
    // A second writer replaced air with stone before the bell removal callbacks.
    let bell = Block::BELL.default_state.id;
    world.set_block_state(&pos, bell, BlockFlags::NOTIFY_ALL);
    assert_eq!(poi(), Some(PoiType::Meeting));
    let air = Block::AIR.default_state.id;
    let change = world
        .write_block_state_if(&pos, air, BlockFlags::NOTIFY_ALL, |_| true)
        .unwrap();
    world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
    world.on_block_state_set(&pos, change, air, BlockFlags::NOTIFY_ALL);
    let after_removal = poi();
    world.set_block_state(
        &pos,
        Block::NETHER_PORTAL.default_state.id,
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    assert_eq!(poi(), Some(PoiType::NetherPortal));
    world.set_block_state(&pos, bell, BlockFlags::NOTIFY_ALL);
    assert_eq!((after_removal, poi()), (None, Some(PoiType::Meeting)));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn silk_touch_drop_listener_replaces_infested_stone() -> Result<(), Box<dyn std::error::Error>>
{
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    world.set_block_state(
        &pos,
        Block::INFESTED_STONE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    server.plugin_manager.register_blocking(
        Arc::new(PlaceStoneOnDrop { clear: true }),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let mut pickaxe = ItemStack::new(1, &Item::IRON_PICKAXE);
    pickaxe.add_enchantment(&pumpkin_data::Enchantment::SILK_TOUCH, 1);
    assert!(world.break_block_naturally(&pos, Some(pickaxe), false, BlockFlags::NOTIFY_ALL));
    assert_eq!(world.get_block(&pos), &Block::AIR);
    assert_eq!(
        world.unsent_block_changes.lock().unwrap().get(&pos),
        Some(&Block::AIR.default_state.id)
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn comparator_reads_honey_from_state_without_an_entity()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    use pumpkin_data::block_properties::{BeeNestLikeProperties, ComparatorLikeProperties};
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let mut hive = BeeNestLikeProperties::default(&Block::BEEHIVE);
    hive.honey_level = 4;
    world.set_block_state(
        &pos,
        hive.to_state_id(&Block::BEEHIVE),
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    world.remove_block_entity(&pos);
    let mut props = ComparatorLikeProperties::default(&Block::COMPARATOR);
    props.facing = HorizontalFacing::East;
    let state = props.to_state_id(&Block::COMPARATOR).to_state();
    assert_eq!(
        ComparatorBlock.get_power(&world, pos.west(), state, &Block::COMPARATOR),
        4
    );
    assert!(world.get_live_block_entity(&pos).is_none());
    world.level.shutdown().await;
    Ok(())
}

async fn load_ticking_test_chunk(world: &Arc<super::World>, pos: BlockPos) -> Arc<ChunkData> {
    let chunk = load_test_chunk(world, pos);
    let entities = world.level.get_entity_chunk(pos.chunk_position()).await;
    world.activate_entity_chunk(&entities);
    chunk
}

fn comparator_batch(world: &super::World, chunk: &ChunkData) -> Vec<BlockPos> {
    let active = std::iter::once(Vector2::new(chunk.x, chunk.z)).collect();
    let mut ticks = pumpkin_world::level::TickData::default();
    world.level.get_tick_data(&mut ticks, &active, 0);
    assert!(ticks.block_ticks.is_empty());
    world.level.get_tick_data(&mut ticks, &active, 0);
    ticks
        .block_ticks
        .into_iter()
        .map(|tick| tick.position)
        .collect()
}

fn tick_comparator(world: &Arc<super::World>, side: &BlockPos) -> bool {
    use pumpkin_data::block_properties::ComparatorLikeProperties;
    world
        .block_registry
        .get_pumpkin_block(Block::COMPARATOR.id)
        .unwrap()
        .on_scheduled_tick(crate::block::OnScheduledTickArgs {
            world,
            block: &Block::COMPARATOR,
            position: side,
            state_id: world.get_block_state_id(side),
        });
    ComparatorLikeProperties::from_state_id(world.get_block_state_id(side)).powered
}

struct RemoveOnComparator(BlockPos, Mutex<Vec<BlockPos>>);

impl EventRwHandler<BlockPhysicsEvent> for RemoveOnComparator {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPhysicsEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let pos = self.0;
            let world = &event.world;
            if event.block_pos == pos.north() {
                // Restore inside a neighbor cascade so both notifications are queued.
                let old = world.get_live_block_entity(&pos).unwrap();
                let nbt = block_record("minecraft:barrel", pos);
                let new = crate::block::entities::block_entity_from_nbt(&nbt).unwrap();
                assert!(world.restore_block_entity(Some(&old), &new, &nbt));
            } else if event.block_pos == pos.east() || event.block_pos == pos.west().west() {
                let remove = {
                    let mut targets = self.1.lock().unwrap();
                    targets.push(event.block_pos);
                    targets.len() == 3 // First notification of the second restore.
                };
                if remove {
                    world.remove_block_entity(&pos);
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_stops_comparator_updates_after_removal() -> Result<(), Box<dyn std::error::Error>>
{
    use pumpkin_data::{
        block_properties::{ComparatorLikeProperties, HorizontalFacing},
        dimension::Dimension,
    };
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_ticking_test_chunk(&world, pos).await;
    world.set_block_state(&pos, Block::BARREL.default_state.id, BlockFlags::NOTIFY_ALL);
    world.set_block_state(
        &pos.west(),
        Block::STONE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let downstream = pos.east().east();
    for (side, facing) in [
        (pos.east(), HorizontalFacing::West),
        (downstream, HorizontalFacing::West),
        (pos.west().west(), HorizontalFacing::East),
    ] {
        world.set_block_state(
            &side.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let mut props = ComparatorLikeProperties::from_state_id(Block::COMPARATOR.default_state.id);
        props.facing = facing;
        world.set_block_state(
            &side,
            props.to_state_id(&Block::COMPARATOR),
            BlockFlags::NOTIFY_ALL,
        );
        assert_eq!(
            world.get_block_state_id(&side),
            props.to_state_id(&Block::COMPARATOR)
        );
        assert!(!world.is_block_tick_scheduled(&side, &Block::COMPARATOR));
    }
    let handler = Arc::new(RemoveOnComparator(pos, Mutex::default()));
    server.plugin_manager.register_blocking(
        handler.clone(),
        crate::plugin::EventPriority::Normal,
        None,
    );
    world.update_neighbor(&pos.north(), &Block::BARREL);
    let targets = handler.1.lock().unwrap().clone();
    assert_eq!(targets.len(), 2);
    assert!(targets.contains(&pos.east()) && targets.contains(&pos.west().west()));
    let sides = [pos.east(), pos.west().west()];
    let advance = || comparator_batch(&world, &chunk);
    world
        .get_live_block_entity(&pos)
        .unwrap()
        .get_inventory()
        .unwrap()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    for side in &sides {
        assert!(tick_comparator(&world, side));
        assert!(!world.is_block_tick_scheduled(side, &Block::COMPARATOR));
    }
    assert_eq!(advance(), [downstream]);
    assert!(tick_comparator(&world, &downstream));
    world.update_neighbor(&pos.north(), &Block::BARREL);
    assert_eq!(handler.1.lock().unwrap().len(), 3);
    assert!(world.get_live_block_entity(&pos).is_none());
    let due = advance();
    assert_eq!(due.len(), 2);
    for side in &sides {
        assert!(due.contains(side));
        assert!(!tick_comparator(&world, side));
    }
    assert_eq!(advance(), [downstream]);
    assert!(!tick_comparator(&world, &downstream));
    assert!(world.get_live_block_entity(&pos).is_none());
    server.shutdown().await;
    Ok(())
}

struct ReplaceShulkerOnDrop {
    calls: std::sync::atomic::AtomicUsize,
    viewer: Arc<crate::entity::player::simulated_player::SimulatedPlayer>,
}
impl EventRwHandler<BlockDropItemEvent> for ReplaceShulkerOnDrop {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockDropItemEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            match self
                .calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            {
                0 => event.cancelled = true,
                1 => {
                    let pos = &event.block_pos;
                    let world = &event.world;
                    assert_eq!(
                        world.get_block(pos),
                        &Block::AIR,
                        "drop event before removal"
                    );
                    assert_eq!(
                        self.viewer.player().open_container_pos.load(),
                        None,
                        "detached shulker is still open"
                    );
                    world.set_block_state(
                        pos,
                        Block::SHULKER_BOX.default_state.id,
                        BlockFlags::UPDATE_KNOWN_SHAPE,
                    );
                    self.viewer
                        .use_block_face(
                            pos,
                            pumpkin_data::BlockDirection::North,
                            pumpkin_util::Hand::Right,
                        )
                        .unwrap();
                }
                _ => {}
            }
        })
    }
}

struct ReplaceOnTemplateClose(BlockPos);
impl EventRwHandler<InventoryCloseEvent> for ReplaceOnTemplateClose {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut InventoryCloseEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let world = event.player.world();
            let pos = self.0;
            if world.get_block(&pos) == &Block::BARREL {
                world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
                world.set_block_state(&pos, Block::BARREL.default_state.id, BlockFlags::NOTIFY_ALL);
                world
                    .get_block_entity(&pos)
                    .unwrap()
                    .get_inventory()
                    .unwrap()
                    .set_stack(0, ItemStack::new(3, &Item::DIAMOND));
            } else {
                world.set_block_state(&pos, Block::DIRT.default_state.id, BlockFlags::NOTIFY_ALL);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn template_close_preserves_replacement_inventory_and_queues_live_state()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::generation::structure::template::BlockPlacer;
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    let chunk = load_test_chunk(&world, pos);
    let viewer = server
        .spawn_simulated_player(
            &world,
            "TemplateViewer",
            pos.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceOnTemplateClose(pos)),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let mut placer = super::block_placer::WorldBlockPlacer::new(&world);
    let open = || -> Result<(), Box<dyn std::error::Error>> {
        world.set_block_state(&pos, Block::CHEST.default_state.id, BlockFlags::NOTIFY_ALL);
        viewer.use_block_face(
            &pos,
            pumpkin_data::BlockDirection::North,
            pumpkin_util::Hand::Right,
        )?;
        assert_eq!(viewer.player().open_container_pos.load(), Some(pos));
        Ok(())
    };
    open()?;
    placer.set_block_with_nbt(
        &pos.0,
        Block::BARREL.default_state,
        block_record("minecraft:barrel", pos),
    );
    placer.finalize();
    let inventory = || {
        world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap()
    };
    assert_eq!(inventory().get_stack(0).item_count, 3);

    world.set_block_entity_custom_data(&pos, "test", "marker", pumpkin_nbt::tag::NbtTag::Int(42));
    chunk.mark_dirty(false);
    placer.set_block_with_nbt(
        &pos.0,
        Block::BARREL.default_state,
        block_record("minecraft:barrel", pos),
    );
    assert!(inventory().get_stack(0).is_empty());
    assert!(
        world
            .get_block_entity_custom_data(&pos, "test", "marker")
            .is_none()
    );
    assert!(chunk.is_dirty());
    let reload = ChunkData::from_bytes(&chunk.to_pump_bytes()?, pos.chunk_position())?;
    assert!(
        pending_record(&reload, pos)
            .unwrap()
            .get_compound("PumpkinCustomData")
            .is_none()
    );

    open()?;
    placer.set_block_state(&pos.0, Block::STONE.default_state);
    placer.finalize();
    assert_eq!(world.get_block(&pos), &Block::DIRT);
    world.queue_block_updates(&placer.changed_positions);
    assert_eq!(
        world.unsent_block_changes.lock().unwrap().get(&pos),
        Some(&Block::DIRT.default_state.id)
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn strict_template_refreshes_tagged_inputs_over_stone()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::structure_block::{
        StructurePlacementSettings, capture_structure_template_from_world,
        place_structure_template_in_world,
    };
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let source = pos.south().south();
    world.set_block_state(
        &source,
        Block::BARREL.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    world
        .get_block_entity(&source)
        .unwrap()
        .get_inventory()
        .unwrap()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
    let capture =
        |at| capture_structure_template_from_world(&world, at, Vector3::new(1, 1, 1), "test", &[]);
    let reader = pos.west();
    add_chest_reader(&world, reader, HorizontalFacing::East);
    let settings = StructurePlacementSettings {
        strict: true,
        ..Default::default()
    };
    assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    assert!(place_structure_template_in_world(
        &world,
        &capture(source),
        pos,
        &settings
    ));
    assert!(world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    assert!(tick_comparator(&world, &reader));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn strict_template_refreshes_a_replaced_barrel_without_neighbor_physics()
-> Result<(), Box<dyn std::error::Error>> {
    check_strict_inventory_replacement(&Block::BARREL, true).await
}

#[tokio::test]
async fn strict_template_refreshes_an_untagged_barrel_reset()
-> Result<(), Box<dyn std::error::Error>> {
    check_strict_inventory_replacement(&Block::BARREL, false).await
}

#[tokio::test]
async fn strict_template_refreshes_the_other_chest_half_on_reset()
-> Result<(), Box<dyn std::error::Error>> {
    check_strict_inventory_replacement(&Block::CHEST, false).await?;
    check_strict_inventory_replacement(&Block::CHEST, true).await
}

async fn check_strict_inventory_replacement(
    block: &'static Block,
    tagged: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::structure_block::{
        StructurePlacementSettings, capture_structure_template_from_world,
        place_structure_template_in_world,
    };
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let (reader, facing) = if block == &Block::CHEST {
        pair_reloaded_chest(&world, pos)?;
        // Only the first half is in the template. The reader faces the untouched half.
        (pos.east().east(), HorizontalFacing::West)
    } else {
        world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
        (pos.west(), HorizontalFacing::East)
    };
    let mut template =
        capture_structure_template_from_world(&world, pos, Vector3::new(1, 1, 1), "test", &[]);
    if !tagged {
        let mut cell = template.palettes[0].blocks()[0].clone();
        cell.nbt = None;
        template.palettes[0] =
            pumpkin_world::generation::structure::template::Palette::new(vec![cell]);
    }
    add_chest_reader(&world, reader, facing);
    let inventory = world
        .get_block_entity(&pos)
        .unwrap()
        .get_inventory()
        .unwrap();
    inventory.set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    assert!(tick_comparator(&world, &reader));
    assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    let settings = StructurePlacementSettings {
        strict: true,
        ..Default::default()
    };
    assert!(place_structure_template_in_world(
        &world, &template, pos, &settings
    ));
    assert!(world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    assert!(!tick_comparator(&world, &reader));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn processed_template_uses_the_final_entity_type() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::generation::structure::template::BlockPlacer;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_test_chunk(&world, pos);
    world.set_block_state(
        &pos,
        Block::TRAPPED_CHEST.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let inventory = || {
        world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap()
    };
    inventory().set_stack(0, ItemStack::new(3, &Item::DIAMOND));
    let mut nbt = block_record("minecraft:chest", pos);
    nbt.put_int("TemplateMarker", 17);
    let mut placer = super::block_placer::WorldBlockPlacer::new(&world);
    placer.set_block_with_nbt(&pos.0, Block::TRAPPED_CHEST.default_state, nbt);
    assert!(inventory().get_stack(0).is_empty());
    let installed = pending_record(&chunk, pos).unwrap();
    assert_eq!(installed.get_string("id"), Some("minecraft:trapped_chest"));
    assert_eq!(installed.get_int("TemplateMarker"), Some(17));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn template_queue_ignores_unloaded_positions_and_repeated_stale_states()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(5, 64, 5);
    load_test_chunk(&world, pos);
    let missing = BlockPos::new(320, 64, 320);
    world.set_block_state(
        &pos,
        Block::DIRT.default_state.id,
        BlockFlags::NOTIFY_LISTENERS,
    );
    world.queue_block_updates(&[
        (pos, Block::STONE.default_state.id),
        (missing, Block::STONE.default_state.id),
        (pos, Block::AIR.default_state.id),
    ]);
    let (current, queued_missing) = {
        let queued = world.unsent_block_changes.lock().unwrap();
        (queued.get(&pos).copied(), queued.contains_key(&missing))
    };
    assert_eq!(current, Some(Block::DIRT.default_state.id));
    assert!(!queued_missing);
    world.level.shutdown().await;
    Ok(())
}

struct RemoveOnClose(BlockPos, std::sync::atomic::AtomicUsize);
impl EventRwHandler<InventoryCloseEvent> for RemoveOnClose {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut InventoryCloseEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                let world = event.player.world();
                world.set_block_state(&self.0, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explosion_drops_only_the_shulker_that_was_removed()
-> Result<(), Box<dyn std::error::Error>> {
    use super::explosion::{BlockInteraction, Explosion};
    use crate::plugin::EventPriority;
    use pumpkin_data::{data_component_impl::ContainerImpl, dimension::Dimension};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pumpkin_util::{GameMode, Hand};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    load_test_chunk(&world, pos);
    let viewer = server
        .spawn_simulated_player(
            &world,
            "BoxViewer",
            pos.north().north().to_f64(),
            GameMode::Creative,
        )
        .await?;
    let handler = Arc::new(ReplaceShulkerOnDrop {
        calls: AtomicUsize::new(0),
        viewer: viewer.clone(),
    });
    server
        .plugin_manager
        .register_blocking(handler.clone(), EventPriority::Normal, None);
    for cancelled in [true, false] {
        world.set_block_state(
            &pos,
            Block::SHULKER_BOX.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world
            .get_live_block_entity(&pos)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing shulker")?
            .set_stack(0, ItemStack::new(3, &Item::DIAMOND));
        if !cancelled {
            viewer.use_block_face(&pos, pumpkin_data::BlockDirection::North, Hand::Right)?;
            assert_eq!(viewer.player().open_container_pos.load(), Some(pos));
        }
        Explosion::new(4.0, pos.to_centered_f64(), BlockInteraction::Destroy).explode(&world);
        if cancelled {
            assert_eq!(handler.calls.load(Ordering::Relaxed), 1);
            assert_eq!(world.get_block(&pos), &Block::AIR);
            assert!(world.entities.load().is_empty());
        }
    }
    assert_eq!(handler.calls.load(Ordering::Relaxed), 2);
    assert_eq!(
        world.unsent_block_changes.lock().unwrap().get(&pos),
        Some(&Block::SHULKER_BOX.default_state.id)
    );
    let entities = world.entities.load_full();
    let mut drops = entities
        .iter()
        .filter_map(|entity| entity.get_item_entity());
    let item = drops.next().ok_or("missing shulker drop")?;
    assert!(drops.next().is_none(), "duplicated the shulker drop");
    let diamonds = {
        let stack = item.get_item_stack().lock().unwrap();
        let contents = stack
            .get_data_component::<ContainerImpl>()
            .ok_or("missing inventory")?;
        assert_eq!(contents.items[0].1.item, &Item::DIAMOND);
        contents.items[0].1.item_count
    };
    assert_eq!(diamonds, 3);
    assert_eq!(world.get_block(&pos), &Block::SHULKER_BOX);
    assert_eq!(viewer.player().open_container_pos.load(), Some(pos));

    // Closing the successor can itself remove the box from a plugin callback.
    let close = Arc::new(RemoveOnClose(pos, AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking(close.clone(), EventPriority::Normal, None);
    let player = viewer.player();
    let screen = player.current_screen_handler.lock().unwrap().clone();
    let cursor = screen.lock().unwrap().get_behaviour().cursor_stack.clone();
    *cursor.lock().unwrap() = ItemStack::new(2, &Item::EMERALD);
    player.on_handled_screen_closed();
    assert_eq!(close.1.load(Ordering::Relaxed), 1, "duplicate close");
    assert_eq!(world.get_block(&pos), &Block::AIR);
    assert!(cursor.lock().unwrap().is_empty());
    assert_eq!(viewer.inventory_count(&Item::EMERALD), 2);
    let state = Block::SHULKER_BOX.default_state.id;
    world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    viewer.use_block_face(&pos, pumpkin_data::BlockDirection::North, Hand::Right)?;
    assert_eq!(player.open_container_pos.load(), Some(pos));
    viewer.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

struct ReplaceOnClick(Arc<crate::entity::player::simulated_player::SimulatedPlayer>);
impl EventRwHandler<InventoryClickEvent> for ReplaceOnClick {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut InventoryClickEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event
                .clicked_item
                .as_ref()
                .is_some_and(|s| s.item == &Item::DIAMOND)
            {
                let world = event.player.world();
                let pos = event.player.open_container_pos.load().unwrap();
                let flags = BlockFlags::NOTIFY_ALL;
                let state = Block::SHULKER_BOX.default_state.id;
                world.set_block_state(&pos, Block::AIR.default_state.id, flags);
                world.set_block_state(&pos, state, flags);
                let owner = world.get_block_entity(&pos).unwrap();
                let stack = ItemStack::new(1, &Item::EMERALD);
                owner.get_inventory().unwrap().set_stack(0, stack);
                self.0
                    .use_block_face(
                        &pos,
                        pumpkin_data::BlockDirection::North,
                        pumpkin_util::Hand::Right,
                    )
                    .unwrap();
            }
        })
    }
}

struct RemoveOnThrow(BlockPos, bool);
impl EventRwHandler<EntitySpawnEvent> for RemoveOnThrow {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_type.parse::<u16>() == Ok(pumpkin_data::entity::EntityType::ITEM.id) {
                if self.1 {
                    let mut placer = super::block_placer::WorldBlockPlacer::new(&event.world);
                    placer.place_without_data(&self.0.0, event.world.get_block_state(&self.0));
                    let replacement = event.world.get_block_entity(&self.0).unwrap();
                    replacement
                        .get_inventory()
                        .unwrap()
                        .set_stack(0, ItemStack::new(1, &Item::GOLD_INGOT));
                    return;
                }
                event.world.set_block_state(
                    &self.0,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shulker_click_cannot_retarget_or_deadlock_on_throw()
-> Result<(), Box<dyn std::error::Error>> {
    check_shulker_throw(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn template_reset_during_throw() -> Result<(), Box<dyn std::error::Error>> {
    check_shulker_throw(true).await
}

fn throw_first_slot(
    player: &crate::entity::player::Player,
) -> pumpkin_protocol::java::server::play::SClickSlot {
    use pumpkin_protocol::{
        VarInt,
        codec::item_stack_seralizer::OptionalItemStackHash,
        java::server::play::{SClickSlot, SlotActionType},
    };
    SClickSlot {
        sync_id: VarInt(i32::from(
            player
                .screen_handler_sync_id
                .load(std::sync::atomic::Ordering::Relaxed),
        )),
        revision: VarInt(0),
        slot: 0,
        button: 0,
        mode: SlotActionType::Throw,
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn furnace_template_reset_during_throw() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    load_test_chunk(&world, pos);
    let viewer = server
        .spawn_simulated_player(
            &world,
            "FurnaceClick",
            pos.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    let player = viewer.player();
    server.plugin_manager.register_blocking(
        Arc::new(RemoveOnThrow(pos, true)),
        crate::plugin::EventPriority::Normal,
        None,
    );
    for block in [&Block::FURNACE, &Block::BLAST_FURNACE, &Block::SMOKER] {
        world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
        let inventory = || {
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
        };
        let old = inventory();
        old.set_stack(0, ItemStack::new(2, &Item::IRON_ORE));
        viewer.use_block_face(
            &pos,
            pumpkin_data::BlockDirection::North,
            pumpkin_util::Hand::Right,
        )?;
        assert_eq!(player.open_container_pos.load(), Some(pos));
        let screen = player.current_screen_handler.lock().unwrap().clone();
        let stale = throw_first_slot(player);
        player.on_slot_click(throw_first_slot(player), &server);
        assert_eq!(inventory().get_stack(0).item, &Item::GOLD_INGOT);
        assert_eq!(old.get_stack(0).item_count, 1);
        assert_eq!(player.open_container_pos.load(), None);
        assert!(player.detached_container(&*screen.lock().unwrap()));
        player.on_slot_click(stale, &server);
        assert_eq!(old.get_stack(0).item_count, 1);
        assert_eq!(inventory().get_stack(0).item, &Item::GOLD_INGOT);
        inventory().set_stack(0, ItemStack::EMPTY.clone());
    }
    viewer.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recipe_placement_stops_after_furnace_reset() -> Result<(), Box<dyn std::error::Error>> {
    check_furnace_recipe(true).await
}

#[tokio::test]
async fn recipe_placement_requires_current_menu_id() -> Result<(), Box<dyn std::error::Error>> {
    check_furnace_recipe(false).await
}

fn iron_smelting_display_id() -> Result<i32, Box<dyn std::error::Error>> {
    use pumpkin_data::recipes::{
        CookingRecipeType, CraftingRecipeTypes, RECIPES_COOKING, RECIPES_CRAFTING,
    };
    let crafting = RECIPES_CRAFTING
        .iter()
        .filter(|recipe| {
            !matches!(
                recipe,
                CraftingRecipeTypes::CraftingSpecial(_)
                    | CraftingRecipeTypes::CraftingDecoratedPot { .. }
            )
        })
        .count();
    let iron = RECIPES_COOKING
        .iter()
        .position(|recipe| {
            matches!(recipe,
                CookingRecipeType::Smelting(recipe) if recipe.ingredient.match_item(&Item::IRON_ORE)
            )
        })
        .ok_or("missing smelting recipe")?;
    Ok(i32::try_from(crafting + iron)?)
}

async fn check_furnace_recipe(reset: bool) -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_inventory::Inventory;
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_protocol::{VarInt, java::server::play::SPlaceRecipe};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    load_test_chunk(&world, pos);
    world.set_block_state(
        &pos,
        Block::FURNACE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let viewer = server
        .spawn_simulated_player(
            &world,
            "RecipeClick",
            pos.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    let player = viewer.player();
    let (connection, _peer) =
        crate::entity::ai::test_support::java_sound_recipient(&server, &world, "RecipePacket")?;
    let client = connection.client.java().ok_or("expected Java player")?;
    let inventory = || {
        world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap()
    };
    let old = inventory();
    viewer.use_block_face(
        &pos,
        pumpkin_data::BlockDirection::North,
        pumpkin_util::Hand::Right,
    )?;
    assert_eq!(player.open_container_pos.load(), Some(pos));
    let display = iron_smelting_display_id()?;
    let id = player
        .screen_handler_sync_id
        .load(std::sync::atomic::Ordering::Relaxed)
        .cast_signed();
    let place = |container_id| {
        client.handle_place_recipe(
            &server,
            player,
            &SPlaceRecipe {
                container_id,
                recipe_display_id: VarInt(display),
                use_max_items: false,
            },
        );
    };
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::IRON_ORE));
    if reset {
        for slot in 1..PlayerInventory::MAIN_SIZE {
            player
                .inventory
                .set_stack(slot, ItemStack::new(64, &Item::STONE));
        }
        old.set_stack(0, ItemStack::new(1, &Item::GOLD_ORE));
        server.plugin_manager.register_blocking(
            Arc::new(RemoveOnThrow(pos, true)),
            crate::plugin::EventPriority::Normal,
            None,
        );
        place(id);
        assert_eq!(player.open_container_pos.load(), None);
        assert_eq!(inventory().get_stack(0).item, &Item::GOLD_INGOT);
        assert_eq!(player.inventory.get_stack(0).item, &Item::IRON_ORE);
        assert_eq!(player.inventory.get_stack(0).item_count, 1);
        assert!(old.get_stack(0).is_empty());
    } else {
        place(id + 1);
        assert!(old.get_stack(0).is_empty());
        assert_eq!(player.inventory.get_stack(0).item, &Item::IRON_ORE);
        assert_eq!(player.inventory.get_stack(0).item_count, 1);
        place(id);
        assert_eq!(old.get_stack(0).item, &Item::IRON_ORE);
        assert!(player.inventory.get_stack(0).is_empty());
    }
    viewer.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_lectern_cannot_give_away_the_book() -> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::player::player_take_lectern_book::PlayerTakeLecternBookEvent;
    use pumpkin_inventory::{Inventory, lectern_screen_handler::LecternScreenHandler};
    use pumpkin_protocol::{VarInt, java::server::play::SContainerButtonClick};

    struct Reload;
    impl EventRwHandler<PlayerTakeLecternBookEvent> for Reload {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerTakeLecternBookEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = event.player.world();
                let nbt = world.get_block_entity_nbt(&event.block_pos).unwrap();
                world.load_block_entity_nbt(event.block_pos, &nbt).unwrap();
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    load_test_chunk(&world, pos);
    world.set_block_state(
        &pos,
        Block::LECTERN.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let old = world.get_block_entity(&pos).unwrap();
    let book_slot = |entity: Arc<dyn crate::block::entities::BlockEntity>| {
        Arc::downcast::<crate::block::entities::lectern::LecternBlockEntity>(entity)
            .ok()
            .unwrap()
            .book_inventory()
    };
    book_slot(old.clone()).set_stack(0, ItemStack::new(1, &Item::WRITABLE_BOOK));
    crate::block::blocks::lectern::LecternBlock::set_has_book(&world, &pos, true);
    let viewer = server
        .spawn_simulated_player(
            &world,
            "BookReader",
            pos.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    viewer.use_block_face(
        &pos,
        pumpkin_data::BlockDirection::North,
        pumpkin_util::Hand::Right,
    )?;
    let player = viewer.player();
    assert_eq!(player.open_container_pos.load(), Some(pos));
    server.plugin_manager.register_blocking(
        Arc::new(Reload),
        crate::plugin::EventPriority::Normal,
        None,
    );
    player.on_container_button_click(&SContainerButtonClick {
        window_id: VarInt(i32::from(
            player
                .screen_handler_sync_id
                .load(std::sync::atomic::Ordering::Relaxed),
        )),
        button_id: VarInt(LecternScreenHandler::TAKE_BOOK_BUTTON_ID),
    });
    let live = world.get_block_entity(&pos).unwrap();
    assert!(!Arc::ptr_eq(&old, &live));
    assert_eq!(book_slot(live).get_stack(0).item, &Item::WRITABLE_BOOK);
    assert_eq!(player.inventory.count(&Item::WRITABLE_BOOK), 0);
    assert!(
        pumpkin_data::block_properties::LecternLikeProperties::from_state_id(
            world.get_block_state_id(&pos)
        )
        .has_book
    );
    viewer.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn detached_crafter_rejects_slot_changes() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_protocol::{VarInt, java::server::play::SContainerSlotStateChanged};
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    load_test_chunk(&world, pos);
    world.set_block_state(
        &pos,
        Block::CRAFTER.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let viewer = server
        .spawn_simulated_player(
            &world,
            "CrafterClick",
            pos.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    viewer.use_block_face(
        &pos,
        pumpkin_data::BlockDirection::North,
        pumpkin_util::Hand::Right,
    )?;
    let player = viewer.player();
    assert_eq!(player.open_container_pos.load(), Some(pos));
    let (connection, _peer) =
        crate::entity::ai::test_support::java_sound_recipient(&server, &world, "SlotPacket")?;
    let old = world.get_block_entity(&pos).unwrap();
    let crafter = old
        .as_any()
        .downcast_ref::<crate::block::entities::crafter::CrafterBlockEntity>()
        .unwrap();
    let disable = |slot| {
        connection
            .client
            .java()
            .unwrap()
            .handle_container_slot_state_changed(
                player,
                &SContainerSlotStateChanged {
                    slot_id: VarInt(slot),
                    container_id: VarInt(i32::from(
                        player
                            .screen_handler_sync_id
                            .load(std::sync::atomic::Ordering::Relaxed),
                    )),
                    new_state: false,
                },
            );
    };
    disable(0);
    assert!(crafter.is_slot_disabled(0));
    world
        .load_block_entity_nbt(pos, &NbtCompound::new())
        .unwrap();
    assert!(!world.is_registered_block_entity(&old));
    disable(1);
    assert!(!crafter.is_slot_disabled(1));
    viewer.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

async fn check_shulker_throw(template: bool) -> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::EventPriority;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::{GameMode, Hand};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    load_test_chunk(&world, pos);
    let viewer = server
        .spawn_simulated_player(
            &world,
            "BoxClick",
            pos.north().north().to_f64(),
            GameMode::Survival,
        )
        .await?;
    world.set_block_state(
        &pos,
        Block::SHULKER_BOX.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let inventory = || {
        world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap()
    };
    inventory().set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    viewer.use_block_face(&pos, pumpkin_data::BlockDirection::North, Hand::Right)?;
    let player = viewer.player();
    let packet = || throw_first_slot(player);
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceOnClick(viewer.clone())),
        EventPriority::Normal,
        None,
    );
    player.on_slot_click(packet(), &server);
    assert_eq!(
        inventory().get_stack(0).item,
        &Item::EMERALD,
        "stale click reached the replacement"
    );
    server.plugin_manager.register_blocking(
        Arc::new(RemoveOnThrow(pos, template)),
        EventPriority::Normal,
        None,
    );
    let (done, completed) = std::sync::mpsc::channel();
    let (actor, srv, click) = (player.clone(), server.clone(), packet());
    std::thread::spawn(move || {
        actor.on_slot_click(click, &srv);
        done.send(()).unwrap();
    });
    completed.recv_timeout(std::time::Duration::from_secs(5))?;
    if template {
        assert_eq!(inventory().get_stack(0).item, &Item::GOLD_INGOT);
    } else {
        assert_eq!(world.get_block(&pos), &Block::AIR);
    }
    assert_eq!(player.open_container_pos.load(), None);
    let entities = world.entities.load_full();
    let mut drops = entities
        .iter()
        .filter_map(|entity| entity.get_item_entity());
    assert_eq!(
        drops.next().unwrap().get_item_stack().lock().unwrap().item,
        &Item::EMERALD
    );
    assert!(drops.next().is_none());
    viewer.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delayed_removal_keeps_successor_piston_indexed() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::world::PistonBlockEntity;
    use pumpkin_data::BlockDirection;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(24, 64, 8);
    load_test_chunk(&world, pos);
    let install = || {
        world.set_block_state(
            &pos,
            Block::MOVING_PISTON.default_state.id,
            BlockFlags::empty(),
        );
        world.add_block_entity(Arc::new(PistonBlockEntity::new(
            pos,
            Block::STONE.default_state,
            BlockDirection::Up,
            true,
            false,
        )));
    };
    install();
    let flags = BlockFlags::empty();
    let air = Block::AIR.default_state.id;
    let change = world
        .write_block_state_if(&pos, air, flags, |_| true)
        .ok_or("missing chunk")?;
    assert!(world.moving_blocks.is_empty());
    install();
    world.on_block_state_set(&pos, change, air, flags);
    assert_eq!(
        world
            .moving_blocks
            .in_chunks(|chunk| chunk == pos.chunk_position()),
        [pos]
    );
    assert!(
        world
            .moving_blocks
            .near(&pumpkin_util::math::boundingbox::BoundingBox::new(
                pos.to_f64(),
                pos.add(1, 1, 1).to_f64()
            ))
            .contains(&pos)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn template_reset_closes_opposite_chest_viewer() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::generation::structure::template::BlockPlacer;
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    let other = pos.east();
    load_test_chunk(&world, pos);
    pair_reloaded_chest(&world, pos)?;
    let viewer = server
        .spawn_simulated_player(
            &world,
            "ChestReset",
            pos.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    for tagged in [false, true] {
        viewer.use_block_face(
            &pos,
            pumpkin_data::BlockDirection::North,
            pumpkin_util::Hand::Right,
        )?;
        assert_eq!(viewer.player().open_container_pos.load(), Some(pos));
        let state = world.get_block_state_id(&other);
        let mut placer = super::block_placer::WorldBlockPlacer::new(&world);
        if tagged {
            placer.set_block_with_nbt(
                &other.0,
                state.to_state(),
                block_record("minecraft:chest", other),
            );
        } else {
            placer.place_without_data(&other.0, state.to_state());
        }
        assert_eq!(viewer.player().open_container_pos.load(), None);
    }
    viewer.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn vacant_piston_restore_preserves_raw_data_until_replacement()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::block_entity_from_nbt;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let position = BlockPos::new(8, 64, 8);
    let chunk = load_test_chunk(&world, position);
    world.set_block_state(
        &position,
        Block::MOVING_PISTON.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    assert_eq!(world.get_block(&position), &Block::MOVING_PISTON);
    assert!(world.get_block_entity(&position).is_none());
    let mut nbt = block_record("minecraft:piston", position.east());
    world.add_block_entity_nbt(position, &nbt);
    world.migrate_pending_block_entities(position.chunk_position());
    assert!(pending_record(&chunk, position).is_none());
    nbt.put_int("x", position.0.x);
    nbt.put_float("progress", 1.0);
    nbt.put_int("RawMarker", 17);
    let piston = block_entity_from_nbt(&nbt).ok_or("invalid piston fixture")?;
    assert!(world.get_live_block_entity(&position).is_none());
    assert!(world.restore_block_entity(None, &piston, &nbt));
    assert!(!world.moving_blocks.is_empty());
    assert!(
        world
            .write_block_state_if(
                &position,
                Block::AIR.default_state.id,
                BlockFlags::NOTIFY_ALL,
                |state| world.matches_block_entity_owner(&position, state, None)
            )
            .is_none()
    );
    let late = block_entity_from_nbt(&nbt).ok_or("missing delayed piston")?;
    world.add_block_entity_if_vacant(late.clone());
    assert!(!world.restore_block_entity(None, &late, &nbt));
    assert!(!world.restore_block_entity(Some(&late), &late, &nbt));
    assert!(world.is_registered_block_entity(&piston));

    assert_eq!(
        pending_record(&chunk, position).and_then(|tag| tag.get_int("RawMarker")),
        Some(17)
    );
    world.set_block_state(
        &position,
        Block::BARREL.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    assert!(world.moving_blocks.is_empty());
    piston.tick(&world);
    let stale = piston
        .as_any()
        .downcast_ref::<crate::block::entities::piston::PistonBlockEntity>()
        .ok_or("not a piston")?;
    stale.last_progress.store(0.5);
    stale.current_progress.store(0.5);
    stale.finish(&world);
    assert_eq!(stale.last_progress.load(), 0.5);
    assert_eq!(stale.current_progress.load(), 0.5);
    stale.current_progress.store(0.0);
    piston.tick(&world);
    assert_eq!(stale.current_progress.load(), 0.0);
    world.update_block_entity(&piston);
    let successor = pending_record(&chunk, position).ok_or("missing successor record")?;
    assert_eq!(successor.get_string("id"), Some("minecraft:barrel"));
    assert_eq!(successor.get_int("RawMarker"), None);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn block_entity_misses_do_not_create_records_and_stale_owners_allow_breaks()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, furnace::FurnaceBlockEntity};

    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, api::events::block::block_break::BlockBreakEvent,
    };

    struct CancelBreak;
    impl EventRwHandler<BlockBreakEvent> for CancelBreak {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<crate::server::Server>,
            event: &'a mut BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            event.cancelled = true;
            Box::pin(async {})
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let position = BlockPos::new(40, 64, 40);
    let chunk_pos = position.chunk_position();
    let chunk = load_test_chunk(&world, position);
    chunk.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);

    let pot = position.east();
    let mut props =
        pumpkin_data::block_properties::DecoratedPotLikeProperties::default(&Block::DECORATED_POT);
    props.cracked = true;
    chunk.set_block_absolute_y(9, 64, 8, props.to_state_id(&Block::DECORATED_POT));
    assert!(world.get_block_drops(&pot, None, None).is_empty());
    assert!(pending_record(&chunk, pot).is_none());
    assert!(world.get_existing_block_entity(&position).is_none());
    assert!(
        !world.block_entities.contains_key(&chunk_pos),
        "lookup miss left a map"
    );
    let stale: Arc<dyn BlockEntity> = Arc::new(FurnaceBlockEntity::new(position));
    assert!(!world.replace_block_entity(&stale, Arc::new(FurnaceBlockEntity::new(position))));
    assert!(
        !world.block_entities.contains_key(&chunk_pos),
        "rejected replace left a map"
    );

    assert!(world.get_block_entity(&position).is_some());
    assert!(world.block_entities.contains_key(&chunk_pos));
    chunk.set_block_absolute_y(8, 64, 8, Block::BARREL.default_state.id);
    assert!(world.get_block_entity(&position).is_none());
    assert!(world.get_live_block_entity(&position).is_some());
    world.migrate_pending_block_entities(chunk_pos);
    let replacement = world
        .get_block_entity(&position)
        .ok_or("missing repaired owner")?;
    assert_eq!(replacement.resource_location(), "minecraft:barrel");
    world.sync_block_entities_to_chunk(&chunk, false);
    let saved = pending_record(&chunk, position).ok_or("missing repaired record")?;
    assert_eq!(saved.get_string("id"), Some("minecraft:barrel"));
    chunk.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);
    assert!(world.break_block_naturally(&position, None, false, BlockFlags::SKIP_DROPS));
    assert!(world.get_live_block_entity(&position).is_none());
    assert!(pending_record(&chunk, position).is_none());
    world.set_block_state(
        &position,
        Block::BARREL.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    chunk.set_block_absolute_y(8, 64, 8, Block::DECORATED_POT.default_state.id);
    let player = server
        .spawn_simulated_player(
            &world,
            "PotBreaker",
            position.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    // The random world spawn can put this position inside spawn protection.
    player.set_permission_level(pumpkin_util::PermissionLvl::Four)?;
    player.player().inventory().set_stack_in_hand(
        pumpkin_util::Hand::Right,
        pumpkin_data::item_stack::ItemStack::new(1, &pumpkin_data::item::Item::IRON_PICKAXE),
    );
    assert!(player.player().break_block(&world, &position));
    assert_eq!(world.get_block(&position), &Block::AIR);
    assert!(world.get_live_block_entity(&position).is_none());
    assert!(pending_record(&chunk, position).is_none());
    server
        .plugin_manager
        .register_blocking(Arc::new(CancelBreak), EventPriority::Normal, None);
    chunk.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);
    chunk.mark_dirty(false);
    assert!(!player.player().break_block(&world, &position));
    assert!(world.get_live_block_entity(&position).is_none());
    assert!(pending_record(&chunk, position).is_none());
    assert!(!chunk.is_dirty());
    player.disconnect().await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn placement_recovers_stale_records_and_preserves_valid_saved_data()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let furnace = BlockPos::new(8, 64, 8);
    let barrel = furnace.east();
    let chunk = load_test_chunk(&world, furnace);

    let mut namespace = NbtCompound::new();
    namespace.put_int("marker", 42);
    let mut custom_data = NbtCompound::new();
    custom_data.put_compound("test", namespace);
    for (position, saved_position, id, data_key) in [
        (furnace, furnace, "minecraft:sign", "BukkitValues"),
        (
            furnace.north(),
            furnace.north(),
            "plugin:furnace",
            "PumpkinCustomData",
        ),
        (
            furnace.south(),
            furnace,
            "minecraft:furnace",
            "PumpkinCustomData",
        ),
    ] {
        let mut stale = block_record(id, saved_position);
        stale.put_compound(data_key, custom_data.clone());
        world.add_block_entity_nbt(position, &stale);
        assert_eq!(world.get_block(&position), &Block::AIR);
        world.set_block_state(
            &position,
            Block::FURNACE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let entity = world
            .get_existing_block_entity(&position)
            .ok_or("furnace blocked by stale saved record")?;
        assert_eq!(entity.resource_location(), "minecraft:furnace");
        assert_eq!(entity.get_position(), position);
        assert!(
            !world.has_block_entity_custom_data(&position, "test", "marker"),
            "recovered furnace inherited custom data from {id} at {saved_position:?}"
        );
        let stored = pending_record(&chunk, position).ok_or("missing recovered furnace record")?;
        assert_eq!(stored.get_string("id"), Some("minecraft:furnace"));
        assert!(stored.get_compound("PumpkinCustomData").is_none());
        assert!(stored.get_compound("BukkitValues").is_none());
    }

    let mut saved = block_record(":barrel", barrel);
    saved.put_compound("BukkitValues", custom_data);
    pumpkin_inventory::sync_write_items_to_nbt(&[ItemStack::new(3, &Item::IRON_ORE)], &mut saved);
    world.add_block_entity_nbt(barrel, &saved);
    world.set_block_state(
        &barrel,
        Block::BARREL.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    world.sync_block_entities_to_chunk(&chunk, true);
    let chunk_pos = barrel.chunk_position();
    let reopened = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
    world
        .level
        .loaded_chunks
        .insert(chunk_pos, std::sync::Arc::new(reopened));
    world.migrate_pending_block_entities(chunk_pos);
    let inventory = world
        .get_existing_block_entity(&barrel)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing saved barrel inventory")?;
    let item = inventory.get_stack(0);
    assert_eq!((item.get_item(), item.item_count), (&Item::IRON_ORE, 3));
    assert_eq!(
        world.get_block_entity_custom_data(&barrel, "test", "marker"),
        Some(pumpkin_nbt::tag::NbtTag::Int(42))
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bed_placement_retains_both_bedrock_block_actors() -> Result<(), Box<dyn std::error::Error>>
{
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let foot = BlockPos::new(8, 64, 8);
    let chunk = load_test_chunk(&world, foot);
    let bed = &Block::RED_BED;
    let mut foot_state = BedProperties::default(bed);
    foot_state.part = BedPart::Foot;
    let head = foot.offset(foot_state.facing.to_offset());
    for pos in [foot, head] {
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
    }

    let state = foot_state.to_state_id(bed);
    let flags = BlockFlags::NOTIFY_ALL;
    let change = world
        .write_block_state_if(&foot, state, flags, |_| true)
        .ok_or("missing bed chunk")?;
    let owner = world.get_live_block_entity(&foot);
    let mut data = block_record("minecraft:bed", foot);
    data.put_int("marker", 42);
    let restored = crate::block::entities::block_entity_from_nbt(&data).ok_or("missing bed")?;
    assert!(world.restore_block_entity(owner.as_ref(), &restored, &data));
    world.on_block_state_set(&foot, change, state, flags);
    assert!(world.is_registered_block_entity(&restored));
    assert_eq!(world.get_block(&head), bed);
    assert_eq!(
        BedProperties::from_state_id(world.get_block_state_id(&head)).part,
        BedPart::Head
    );
    for pos in [foot, head] {
        let actor = world
            .bedrock_block_entity_data(world.get_block_state_id(&pos), pos)
            .ok_or("missing bed actor")?;
        assert_eq!(actor.get_string("id"), Some("Bed"));
    }
    assert!(pending_record(&chunk, head).is_none());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn furnace_lookup_preserves_identity_through_placement()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let state = Block::FURNACE.default_state.id;
    for (position, flags) in [
        (pos, BlockFlags::NOTIFY_ALL),
        (pos.east(), BlockFlags::SKIP_BLOCK_ADDED_CALLBACK),
    ] {
        let change = world
            .write_block_state_if(&position, state, flags, |_| true)
            .ok_or("missing chunk")?;
        let furnace = world
            .get_live_block_entity(&position)
            .ok_or("missing furnace before callback")?;
        let inventory = furnace
            .clone()
            .get_inventory()
            .ok_or("missing furnace inventory")?;
        inventory.set_stack(
            0,
            pumpkin_data::item_stack::ItemStack::new(3, &pumpkin_data::item::Item::IRON_ORE),
        );
        world.on_block_state_set(&position, change, state, flags);
        assert_eq!(inventory.get_stack(0).item_count, 3);
        assert!(world.is_registered_block_entity(&furnace));
        assert_eq!(furnace.resource_location(), "minecraft:furnace");
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn weathering_rebuilt_copper_chest_refreshes_the_opposite_reader()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let left = BlockPos::new(8, 64, 8);
    let right = left.east();
    let reader = left.west();
    load_test_chunk(&world, left);
    let mut props = ChestLikeProperties::default(&Block::COPPER_CHEST);
    props.facing = HorizontalFacing::North;
    props.r#type = ChestType::Left;
    world.set_block_state(
        &left,
        props.to_state_id(&Block::COPPER_CHEST),
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    props.r#type = ChestType::Right;
    world.set_block_state(
        &right,
        props.to_state_id(&Block::COPPER_CHEST),
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    world.remove_block_entity(&right);
    add_chest_reader(&world, reader, HorizontalFacing::East);
    let inventory = world
        .get_live_block_entity(&left)
        .unwrap()
        .get_inventory()
        .unwrap();
    for slot in 0..inventory.size() {
        inventory.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
    }
    assert!(tick_comparator(&world, &reader));
    assert_eq!(ComparatorBlock.get_output_level(&world, reader), 15);
    assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    assert!(world.get_live_block_entity(&right).is_none());
    world.set_block_state(
        &right,
        props.to_state_id(&Block::EXPOSED_COPPER_CHEST),
        BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    assert!(world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    assert!(tick_comparator(&world, &reader));
    assert_eq!(ComparatorBlock.get_output_level(&world, reader), 8);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_entity_retention_follows_copper_families_and_repairs_missing_owners()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let place = |block: &'static Block| {
        world.set_block_state(
            &pos,
            block.default_state.id,
            BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
        );
        world
            .get_live_block_entity(&pos)
            .ok_or("missing registered owner")
    };
    let wood = place(&Block::CHEST)?;
    let copper = place(&Block::COPPER_CHEST)?;
    assert!(!Arc::ptr_eq(&wood, &copper));
    let inventory = copper
        .clone()
        .get_inventory()
        .ok_or("missing copper chest inventory")?;
    inventory.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
    world.set_block_state(
        &pos,
        Block::EXPOSED_COPPER_CHEST.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    assert!(world.is_registered_block_entity(&copper));
    assert_eq!(inventory.get_stack(0).item_count, 3);
    let statue = place(&Block::COPPER_GOLEM_STATUE)?;
    assert!(Arc::ptr_eq(
        &statue,
        &place(&Block::OXIDIZED_COPPER_GOLEM_STATUE)?
    ));
    let furnace = place(&Block::FURNACE)?;
    world.remove_block_entity(&pos);
    let mut state = pumpkin_data::block_properties::FurnaceLikeProperties::default(&Block::FURNACE);
    state.lit = true;
    world.set_block_state(
        &pos,
        state.to_state_id(&Block::FURNACE),
        BlockFlags::empty(),
    );
    let repaired = world
        .get_live_block_entity(&pos)
        .ok_or("missing lit furnace")?;
    assert!(!Arc::ptr_eq(&furnace, &repaired));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn delayed_removal_drains_only_the_outgoing_furnace() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::block::entities::{BlockEntity, furnace::FurnaceBlockEntity};
    use pumpkin_inventory::Inventory;
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    let install = || {
        world.set_block_state(
            &pos,
            Block::FURNACE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let furnace = Arc::new(FurnaceBlockEntity::new(pos));
        furnace
            .recipes_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert("minecraft:iron_ingot_from_smelting_iron_ore".into(), 10);
        furnace.set_stack(0, ItemStack::new(3, &Item::IRON_ORE));
        world.add_block_entity(furnace.clone());
        furnace
    };
    let original = install();
    let chest = Block::CHEST.default_state.id;
    let flags = BlockFlags::NOTIFY_ALL;
    let change = world
        .write_block_state_if(&pos, chest, flags, |_| true)
        .ok_or("missing chunk")?;
    assert_eq!(original.get_stack(0).item_count, 3);
    let replacement = install();
    world.on_block_state_set(&pos, change, chest, flags);
    assert!(original.get_stack(0).is_empty());
    let remaining = |furnace: &FurnaceBlockEntity| {
        furnace
            .recipes_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    };
    assert_eq!((remaining(&original), remaining(&replacement)), (0, 1));
    assert_eq!(replacement.get_stack(0).item_count, 3);
    assert!(world.is_registered_block_entity(&(replacement as Arc<dyn BlockEntity>)));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn replaced_placement_preserves_command_block_settings()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, command_block::CommandBlockEntity};
    use std::sync::atomic::Ordering;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    assert!(world.level_info.load().game_rules.send_command_feedback);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_test_chunk(&world, pos);
    let state = Block::COMMAND_BLOCK.default_state.id;
    let flags = BlockFlags::NOTIFY_ALL;
    let change = world
        .write_block_state_if(&pos, state, flags, |_| true)
        .ok_or("missing chunk")?;
    let replacement = Arc::new(CommandBlockEntity::new(pos, false, false));
    world.add_block_entity(replacement.clone());
    world.on_block_state_set(&pos, change, state, flags);
    assert!(!replacement.track_output.load(Ordering::Relaxed));
    assert!(world.is_registered_block_entity(&(replacement as Arc<dyn BlockEntity>)));
    assert_eq!(
        pending_record(&chunk, pos).and_then(|nbt| nbt.get_bool("TrackOutput")),
        Some(false)
    );
    world.level.shutdown().await;
    Ok(())
}

fn add_chest_reader(world: &Arc<super::World>, reader: BlockPos, facing: HorizontalFacing) {
    let flags = BlockFlags::NOTIFY_ALL;
    world.set_block_state(&reader.down(), Block::STONE.default_state.id, flags);
    let mut props =
        pumpkin_data::block_properties::ComparatorLikeProperties::default(&Block::COMPARATOR);
    props.facing = facing;
    world.set_block_state(&reader, props.to_state_id(&Block::COMPARATOR), flags);
    assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
}

struct ReloadChestOnPhysics(BlockPos, std::sync::atomic::AtomicBool);

impl EventRwHandler<BlockPhysicsEvent> for ReloadChestOnPhysics {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPhysicsEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.block_pos == self.0.east()
                && !self.1.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                assert!(
                    event
                        .world
                        .load_block_entity_nbt(self.0, &NbtCompound::new())
                        .is_some()
                );
            }
        })
    }
}

struct OnUnpack(BlockPos, fn(&Arc<super::World>, BlockPos));

impl EventRwHandler<crate::plugin::api::events::world::loot_generate::LootGenerateEvent>
    for OnUnpack
{
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut crate::plugin::api::events::world::loot_generate::LootGenerateEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let world =
                server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
            (self.1)(&world, self.0);
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_chest_rejects_detached_hopper_input() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    let other = pos.east();
    load_test_chunk(&world, pos);
    let chest = pair_reloaded_chest(&world, pos)?;
    add_chest_reader(&world, other.east(), HorizontalFacing::West);
    world.remove_block_entity(&other);
    *chest.loot_table.lock().unwrap() = Some("minecraft:blocks/dirt".into());
    server.plugin_manager.register_blocking(
        Arc::new(OnUnpack(other, |world, pos| {
            world.remove_block_entity(&pos);
        })),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let input = crate::block::entities::hopper::HopperBlockEntity::get_container_at(&world, &other);
    assert!(world.get_live_block_entity(&other).is_none());
    assert!(input.is_none());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_chest_updates_after_unpack() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(40, 64, 40);
    let other = pos.east();
    load_test_chunk(&world, pos);
    let chest = pair_reloaded_chest(&world, pos)?;
    world.remove_block_entity(&other);
    *chest.loot_table.lock().unwrap() = Some("minecraft:blocks/dirt".into());
    let (viewer, peer) =
        crate::entity::ai::test_support::java_sound_recipient(&server, &world, "LootViewer")?;
    viewer.set_gamemode(pumpkin_util::GameMode::Spectator);
    let registry = &world.block_registry;
    let menu =
        || registry.get_screen_handler_factory(&Block::CHEST, &viewer, &other, &server, &world);
    assert!(menu().is_none() && world.get_live_block_entity(&other).is_none());
    assert!(chest.loot_table.lock().unwrap().is_some());
    viewer.set_gamemode(pumpkin_util::GameMode::Survival);
    let waterlog = |target| {
        server.plugin_manager.register_blocking(
            Arc::new(OnUnpack(target, |world, pos| {
                assert!(world.get_block_entity(&pos).is_some());
                assert!(!world.is_block_tick_scheduled(&pos.east(), &Block::COMPARATOR));
                if let Some(wet) =
                    Block::CHEST.set_waterlogged(world.get_block_state_id(&pos), true)
                {
                    world.set_block_state(&pos, wet, BlockFlags::UPDATE_KNOWN_SHAPE);
                }
            })),
            crate::plugin::EventPriority::Normal,
            Some("waterlog".into()),
        );
    };

    // Without a comparator, only the opener can roll the second half.
    let mut packed = block_record("minecraft:chest", other);
    packed.put_string("LootTable", "minecraft:blocks/dirt".into());
    for target in [other, pos] {
        let dry = world.get_block_state_id(&target);
        world.add_block_entity_nbt(other, &packed);
        let clicked = world.get_existing_block_entity(&other).unwrap();
        assert!(clicked.has_loot_table());
        waterlog(target);
        assert!(menu().is_none(), "state changed at {target:?}");
        drop(server.plugin_manager.unregister_handlers("waterlog"));
        assert!(!clicked.has_loot_table());
        assert!(chest.loot_table.lock().unwrap().is_some());
        world.set_block_state(&target, dry, BlockFlags::UPDATE_KNOWN_SHAPE);
        world.remove_block_entity(&other);
    }

    waterlog(other);
    add_chest_reader(&world, other.east(), HorizontalFacing::West);
    assert!(menu().is_none());
    drop(server.plugin_manager.unregister_handlers("waterlog"));
    assert!(world.is_block_tick_scheduled(&other.east(), &Block::COMPARATOR));
    assert!(menu().is_some());
    assert!(
        chest
            .items
            .read()
            .unwrap()
            .iter()
            .any(|stack| stack.item == &Item::DIRT)
    );

    world.remove_block_entity(&other);
    *chest.loot_table.lock().unwrap() = Some("minecraft:blocks/dirt".into());
    server.plugin_manager.register_blocking(
        Arc::new(OnUnpack(other, |world, pos| {
            world.set_block_state(
                &pos,
                Block::BARREL.default_state.id,
                BlockFlags::UPDATE_KNOWN_SHAPE,
            );
        })),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let refused = menu().is_none();
    assert_eq!(world.get_block(&other), &Block::BARREL);
    assert!(refused);
    let client = viewer.client.java().unwrap();
    assert!(client.try_send_packet(&CKeepAlive::new(1)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let packets = crate::entity::ai::test_support::read_java_packets_through_marker(
        &mut decoder,
        pumpkin_data::packet::CURRENT_MC_VERSION,
        1,
    )
    .await?;
    let key = b"container.spectatorCantOpen";
    assert!(
        packets
            .iter()
            .any(|packet| packet.payload.windows(key.len()).any(|part| part == key))
    );
    server.shutdown().await;
    Ok(())
}

fn pair_reloaded_chest(
    world: &Arc<super::World>,
    position: BlockPos,
) -> Result<Arc<crate::block::entities::chest::ChestBlockEntity>, Box<dyn std::error::Error>> {
    use crate::block::entities::chest::ChestBlockEntity;
    let neighbor = position.east();
    let block = &Block::CHEST;
    let mut properties = ChestLikeProperties::default(block);
    properties.facing = HorizontalFacing::North;
    properties.r#type = ChestType::Single;
    let flags = BlockFlags::NOTIFY_ALL;
    world.set_block_state(&neighbor, properties.to_state_id(block), flags);
    properties.r#type = ChestType::Left;
    let state = properties.to_state_id(block);
    let change = world
        .write_block_state_if(&position, state, flags, |_| true)
        .ok_or("missing chest chunk")?;
    let original = world
        .get_existing_block_entity(&position)
        .ok_or("missing original chest")?;
    let reloaded = Arc::new(ChestBlockEntity::new(position));
    assert!(world.replace_block_entity(&original, reloaded.clone()));
    assert_eq!(
        ChestLikeProperties::from_state_id(world.get_block_state_id(&neighbor)).r#type,
        ChestType::Single
    );

    world.on_block_state_set(&position, change, state, flags);

    assert_eq!(
        ChestLikeProperties::from_state_id(world.get_block_state_id(&neighbor)).r#type,
        ChestType::Right
    );
    assert!(world.is_registered_block_entity(
        &(reloaded.clone() as Arc<dyn crate::block::entities::BlockEntity>)
    ));
    Ok(reloaded)
}

fn check_chest_command_repairs(
    world: &Arc<super::World>,
    neighbor: BlockPos,
    check_pair: impl Fn(),
) {
    let dry = world.get_block_state_id(&neighbor);
    let wet = Block::CHEST.set_waterlogged(dry, true).unwrap();
    let flags = BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
    for state in [dry, wet, dry] {
        let input = crate::command::argument_types::block::BlockInput::new(
            &Block::CHEST,
            state,
            vec![],
            None,
        );
        let previous = world.get_block_state_id(&neighbor);
        let changed = world.place_block_input(&neighbor, &input, flags);
        assert_eq!(changed, previous != state);
        if changed {
            world.update_neighbours_on_block_set(&neighbor, previous);
        }
        check_pair();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chest_placement_pairs_after_reload_and_refreshes_both_comparator_inputs()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let position = BlockPos::new(47, 64, 40);
    let neighbor = position.east();
    let chunk = load_ticking_test_chunk(&world, position).await;
    let partner = load_test_chunk(&world, neighbor);
    let chest = pair_reloaded_chest(&world, position)?;
    let reader = position.west();
    add_chest_reader(&world, reader, HorizontalFacing::East);
    let other = world.get_live_block_entity(&neighbor).unwrap();
    let inventory = other.get_inventory().unwrap();
    inventory.set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    assert!(tick_comparator(&world, &reader));
    assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    world.remove_block_entity(&neighbor);
    assert!(world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    let run_tick = || {
        assert!(comparator_batch(&world, &chunk).contains(&reader));
        tick_comparator(&world, &reader)
    };
    assert!(!run_tick());
    assert!(world.get_live_block_entity(&neighbor).is_none());
    let inventory: Arc<dyn pumpkin_inventory::Inventory> = chest.clone();
    for slot in 0..inventory.size() {
        inventory.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
    }
    assert!(tick_comparator(&world, &reader));
    assert_eq!(ComparatorBlock.get_output_level(&world, reader), 15);
    assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    let viewer = server
        .spawn_simulated_player(
            &world,
            "ChestViewer",
            position.north().north().to_f64(),
            pumpkin_util::GameMode::Creative,
        )
        .await?;
    let check_pair = || {
        // The rebuilt half can be loaded outside the ticking chunk.
        assert!(run_tick());
        assert_eq!(ComparatorBlock.get_output_level(&world, reader), 8);
        world.remove_block_entity(&neighbor);
        assert!(run_tick());
        assert_eq!(ComparatorBlock.get_output_level(&world, reader), 15);
    };
    viewer.use_block_face(
        &position,
        pumpkin_data::BlockDirection::North,
        pumpkin_util::Hand::Right,
    )?;
    assert_eq!(viewer.player().open_container_pos.load(), Some(position));
    viewer.player().close_handled_screen();
    check_pair();

    // A hopper can rebuild the missing half even when no items move.
    let combined =
        crate::block::entities::hopper::HopperBlockEntity::get_container_at(&world, &neighbor)
            .unwrap();
    assert_eq!(combined.size(), 54);
    check_pair();

    let dry = world.get_block_state_id(&neighbor);
    let wet = Block::CHEST.set_waterlogged(dry, true).unwrap();
    check_chest_command_repairs(&world, neighbor, check_pair);
    let placement = world
        .place_block_state_if(&neighbor, dry, BlockFlags::NOTIFY_ALL, |_| true)
        .unwrap();
    assert_eq!(placement.previous, dry);
    check_pair();

    let legacy = legacy_chunk(&partner)?;
    world
        .level
        .loaded_chunks
        .insert(neighbor.chunk_position(), Arc::new(legacy));
    world.migrate_pending_block_entities(neighbor.chunk_position());
    check_pair();

    world.set_block_state(&neighbor, wet, BlockFlags::UPDATE_KNOWN_SHAPE);
    assert!(
        !world.is_block_tick_scheduled(&reader, &Block::COMPARATOR),
        "silent update notified the opposite reader"
    );
    world.remove_block_entity(&neighbor);
    world.set_block_state(&neighbor, dry, BlockFlags::NOTIFY_ALL);
    check_pair();

    add_chest_reader(&world, neighbor.east(), HorizontalFacing::West);
    let reload = Arc::new(ReloadChestOnPhysics(neighbor, false.into()));
    server.plugin_manager.register_blocking(
        reload.clone(),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let nbt = block_record("minecraft:chest", neighbor);
    let restored = crate::block::entities::block_entity_from_nbt(&nbt).unwrap();
    assert!(world.restore_block_entity(None, &restored, &nbt));
    assert!(reload.1.load(std::sync::atomic::Ordering::Relaxed));
    check_pair();

    server.shutdown().await;
    Ok(())
}

fn legacy_chunk(saved: &ChunkData) -> Result<ChunkData, Box<dyn std::error::Error>> {
    use pumpkin_nbt::{Nbt, deserializer::NbtReadHelperJava};
    let bytes = saved.to_bytes()?;
    let mut cursor = std::io::Cursor::new(bytes.as_ref());
    let mut nbt = Nbt::read(&mut NbtReadHelperJava::new(&mut cursor))?;
    nbt.root_tag
        .child_tags
        .remove("PumpkinBlockEntityRecordsChecked");
    Ok(ChunkData::from_bytes(
        &nbt.write(),
        Vector2::new(saved.x, saved.z),
    )?)
}

#[tokio::test]
async fn legacy_block_entity_recovery_survives_chunk_relighting()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_world::{
        ProtoChunk,
        chunk_system::chunk_state::{Chunk, StagedChunkEnum},
    };

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk_pos = Vector2::new(0, 0);
    let furnace = BlockPos::new(8, 64, 8);
    let barrel = furnace.east();
    let saved = ChunkData::empty(0, 0);
    saved.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);
    saved.set_block_absolute_y(9, 64, 8, Block::BARREL.default_state.id);
    saved.set_block_absolute_y(7, 64, 8, Block::TEST_INSTANCE_BLOCK.default_state.id);
    let mut bed = BedProperties::default(&Block::RED_BED);
    bed.facing = HorizontalFacing::South;
    for (z, part) in [(8, BedPart::Foot), (9, BedPart::Head)] {
        bed.part = part;
        saved.set_block_absolute_y(8, 80, z, bed.to_state_id(&Block::RED_BED));
    }
    let mut barrel_nbt = block_record("minecraft:barrel", barrel);
    let mut custom = NbtCompound::new();
    custom.put_int("marker", 42);
    barrel_nbt.put_compound("PumpkinCustomData", custom);
    saved
        .pending_block_entities
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(barrel, barrel_nbt.clone());
    let legacy = legacy_chunk(&saved)?;
    let mut proto = ProtoChunk::from_chunk_data(&legacy, &world.level.world_gen.load());
    proto.stage = StagedChunkEnum::Full;
    let mut chunk = Chunk::Proto(Box::new(proto));
    chunk.upgrade_to_level_chunk(&world.dimension, &LightingEngineConfig::Default);
    let Chunk::Level(chunk) = chunk else {
        return Err("relit chunk did not reach the level stage".into());
    };
    assert_eq!(
        chunk.section.get_block_absolute_y(8, 64, 8),
        Some(Block::FURNACE.default_state.id)
    );
    assert!(pending_record(&chunk, furnace).is_none());
    world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
    let air = barrel.east();
    let mut stale = barrel_nbt.clone();
    stale.put_int("x", air.0.x);
    world.add_block_entity_nbt(air, &stale);
    world
        .forced_chunks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(chunk_pos);
    world.update_active_chunks();
    assert_eq!(
        world
            .bedrock_chunk_block_actors(&chunk)
            .iter()
            .filter(|actor| actor.get_string("id") == Some("Bed")
                && actor.get_byte("color") == Some(14))
            .count(),
        2
    );
    assert_eq!(
        world
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_type(&furnace.west()),
        Some(pumpkin_data::poi_type::PoiType::TestInstance)
    );

    let reopened = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
    assert!(pending_record(&reopened, air).is_none());
    let recovered = pending_record(&reopened, furnace).ok_or("missing recovered furnace")?;
    assert_eq!(recovered.get_string("id"), Some("minecraft:furnace"));
    assert_eq!(pending_record(&reopened, barrel), Some(barrel_nbt));
    assert!(reopened.legacy_block_entity_positions().is_none());
    world
        .level
        .loaded_chunks
        .insert(chunk_pos, std::sync::Arc::new(reopened));
    world.set_block_state(&air, Block::BARREL.default_state.id, BlockFlags::NOTIFY_ALL);
    assert!(!world.custom_block_entity_data.contains_key(&air));
    world.level.shutdown().await;
    Ok(())
}

fn dense_furnace_anvil_fixture(
    chunk_pos: Vector2<i32>,
    full_sections: i32,
    misplaced: &[BlockPos],
) -> NbtCompound {
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::chunk::format::anvil::WORLD_DATA_VERSION;

    let mut furnace = NbtCompound::new();
    furnace.put_string("Name", "minecraft:furnace".into());
    let mut block_states = NbtCompound::new();
    block_states.put_list("palette", vec![NbtTag::Compound(furnace)]);

    let sections = (0..full_sections)
        .map(|y| {
            let mut section = NbtCompound::new();
            section.put_int("Y", y);
            section.put_compound("block_states", block_states.clone());
            NbtTag::Compound(section)
        })
        .collect();
    let mut legacy = NbtCompound::new();
    legacy.put_int("DataVersion", WORLD_DATA_VERSION);
    legacy.put_int("xPos", chunk_pos.x);
    legacy.put_int("zPos", chunk_pos.y);
    legacy.put_int("yPos", 0);
    legacy.put_string("Status", "minecraft:full".into());
    legacy.put_list("sections", sections);
    let mut records = Vec::new();
    for pos in misplaced {
        records.push(NbtTag::Compound(block_record("minecraft:furnace", *pos)));
    }
    let mut valid = block_record("minecraft:furnace", BlockPos::new(0, 0, 0));
    let mut custom = NbtCompound::new();
    custom.put_int("marker", 42);
    valid.put_compound("PumpkinCustomData", custom);
    records.push(NbtTag::Compound(valid));
    legacy.put_list("block_entities", records);
    legacy
}

#[tokio::test]
async fn dense_legacy_block_entity_chunk_round_trips_in_pump_format()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::Nbt;
    use pumpkin_world::chunk::{
        format::pump::PumpFile,
        io::{FileIO, LoadedData, file_manager::ChunkFileManager},
        palette::BlockPalette,
    };

    // Sixteen full sections reach the old decoder limit. Recovery must save the next one too.
    const FULL_SECTIONS: i32 = 17;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk_pos = Vector2::new(0, 0);
    let below_sections = BlockPos::new(0, -1, 0);
    let above_sections = BlockPos::new(0, 300, 0);
    assert!(world.is_in_build_limit(below_sections));
    assert!(world.is_in_build_limit(above_sections));
    let misplaced = [
        BlockPos::new(-1, 0, 0),
        BlockPos::new(0, 10_000, 0),
        below_sections,
        above_sections,
    ];
    let legacy = dense_furnace_anvil_fixture(chunk_pos, FULL_SECTIONS, &misplaced);
    let chunk = Arc::new(ChunkData::from_bytes(
        &Nbt::from(legacy).write(),
        chunk_pos,
    )?);
    let converted = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
    for pos in misplaced {
        assert!(pending_record(&chunk, pos).is_some());
        assert!(pending_record(&converted, pos).is_none());
    }
    assert!(pending_record(&converted, BlockPos::new(0, 0, 0)).is_some());
    assert!(!chunk.is_dirty());

    world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
    world.migrate_pending_block_entities(chunk_pos);
    assert!(chunk.is_dirty());

    let level_folder = &world.level.level_folder;
    let writer = ChunkFileManager::<PumpFile, ChunkData>::new(());
    writer
        .save_chunks(level_folder, vec![(chunk_pos, chunk)])
        .await?;
    writer.flush_all().await;
    drop(writer);

    let reader = ChunkFileManager::<PumpFile, ChunkData>::new(());
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    reader.fetch_chunks(level_folder, &[chunk_pos], tx).await;
    let reloaded = match rx.recv().await {
        Some(LoadedData::Loaded(chunk)) => chunk,
        Some(LoadedData::Error((_, error))) => return Err(error.into()),
        _ => return Err("recovered Pump chunk is missing".into()),
    };
    assert!(reloaded.legacy_block_entity_positions().is_none());
    let last = BlockPalette::SIZE as i32 - 1;
    let last_furnace = BlockPos::new(last, FULL_SECTIONS * BlockPalette::SIZE as i32 - 1, last);
    let retained_marker = {
        let records = reloaded
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(records.len(), FULL_SECTIONS as usize * BlockPalette::VOLUME);
        assert!(misplaced.iter().all(|pos| !records.contains_key(pos)));
        assert_eq!(
            records
                .get(&last_furnace)
                .and_then(|record| record.get_string("id")),
            Some("minecraft:furnace")
        );
        records
            .get(&BlockPos::new(0, 0, 0))
            .and_then(|record| record.get_compound("PumpkinCustomData"))
            .and_then(|custom| custom.get_int("marker"))
    };
    assert_eq!(retained_marker, Some(42));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn free_creaking_damage_listener_changes_the_island_plan()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, mob::creaking::CreakingEntity};
    use crate::plugin::{
        BoxFuture, EventRwHandler, PluginManager,
        api::events::{
            EventPriority, block::block_physics::BlockPhysicsEvent,
            entity::entity_damage::EntityDamageEvent,
        },
    };
    use pumpkin_config::world::EntityIslandsConfig;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;

    struct Listener;
    impl EventRwHandler<BlockPhysicsEvent> for Listener {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<crate::server::Server>,
            _event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(std::future::ready(()))
        }
    }
    impl EventRwHandler<EntityDamageEvent> for Listener {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<crate::server::Server>,
            _event: &'a mut EntityDamageEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let entities = (0..16)
        .map(|index| {
            let entity = Entity::new(
                world.clone(),
                Vector3::new(f64::from(index) * 256.0, 64.0, 0.0),
                if index == 0 {
                    &EntityType::CREAKING
                } else {
                    &EntityType::PIG
                },
            );
            if index == 0 {
                CreakingEntity::new(entity) as Arc<dyn EntityBase>
            } else {
                Arc::new(entity) as Arc<dyn EntityBase>
            }
        })
        .collect::<Vec<_>>();
    let tickable: Vec<_> = entities.iter().collect();
    let config = EntityIslandsConfig::default();
    let unrelated = PluginManager::new(Vec::new());
    unrelated.register_blocking::<BlockPhysicsEvent, _>(
        Arc::new(Listener),
        EventPriority::Normal,
        None,
    );
    let plan = world
        .plan_entity_islands(&unrelated, &config, &entities, &tickable, &[])
        .ok_or("separated free Creaking fixture must plan in parallel")?;
    assert!(plan.islands.len() > 1);
    let relevant = PluginManager::new(Vec::new());
    relevant.register_blocking::<EntityDamageEvent, _>(
        Arc::new(Listener),
        EventPriority::Normal,
        None,
    );
    assert!(
        world
            .plan_entity_islands(&relevant, &config, &entities, &tickable, &[])
            .is_none()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn idle_linked_creaking_connects_attackers_to_remote_heart_readers()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, mob::creaking::CreakingEntity};
    use crate::plugin::PluginManager;
    use pumpkin_config::world::EntityIslandsConfig;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let position = Vector3::new(0.5, 64.0, 0.5);
    let creaking = CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
    let mut entities = (0..16)
        .map(|index| {
            let x = match index {
                0 => position.x,
                1 => 50.5,
                _ => f64::from(index) * 256.0,
            };
            Arc::new(Entity::new(
                world.clone(),
                Vector3::new(x, position.y, position.z),
                &EntityType::PIG,
            )) as Arc<dyn EntityBase>
        })
        .collect::<Vec<_>>();
    entities.push(creaking.clone());
    // An idle protector can still be hit by the first ticking entity.
    let tickable: Vec<_> = entities[..16].iter().collect();
    let config = EntityIslandsConfig {
        unaudited_reach: 0.0,
        ..EntityIslandsConfig::default()
    };
    let plugins = PluginManager::new(Vec::new());
    let joined = || -> Result<bool, &'static str> {
        let plan = world
            .plan_entity_islands(&plugins, &config, &entities, &tickable, &[])
            .ok_or("fixture should have parallel islands")?;
        Ok(plan
            .islands
            .iter()
            .any(|island| island.contains(&0) && island.contains(&1)))
    };
    assert!(!joined()?);
    creaking.set_transient(BlockPos::new(30, 64, 0));
    assert!(joined()?);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn comparator_callback_updates_and_saves_a_second_chest_in_the_same_flush()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use crate::plugin::api::events::{EventPriority, block::block_physics::BlockPhysicsEvent};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    struct FillChest {
        trigger: BlockPos,
        target: Arc<ChestBlockEntity>,
    }

    impl EventRwHandler<BlockPhysicsEvent> for FillChest {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if event.block_pos == self.trigger {
                self.target.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
                event.cancelled = true;
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let chunk_pos = Vector2::new(0, 0);
    let chunk = ChunkData::empty_sync(0, 0);
    world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
    let [first, second] = [3, 10].map(|x| Arc::new(ChestBlockEntity::new(BlockPos::new(x, 64, 3))));
    let trigger = first.position.add(1, 0, 0);
    let flags = BlockFlags::UPDATE_KNOWN_SHAPE | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK;
    for chest in [&first, &second] {
        world.set_block_state(&chest.position, Block::CHEST.default_state.id, flags);
        world.add_block_entity(chest.clone());
    }
    world.set_block_state(&trigger, Block::COMPARATOR.default_state.id, flags);
    server.plugin_manager.register_blocking(
        Arc::new(FillChest {
            trigger,
            target: second.clone(),
        }),
        EventPriority::Normal,
        None,
    );
    first.mark_dirty();
    world.flush_block_entities(vec![first, second.clone()]);

    assert_eq!(second.get_stack(0).item_count, 5);
    let saved = chunk
        .pending_block_entities
        .lock()
        .unwrap()
        .get(&second.position)
        .cloned()
        .ok_or("missing saved chest")?;
    let restored = ChestBlockEntity::from_nbt(&saved, second.position);
    assert_eq!(
        (
            second.is_comparator_dirty(),
            restored.get_stack(0).item_count
        ),
        (false, 5)
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delayed_chest_removal_preserves_the_replacement_inventory()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), chunk.clone());
    let copper = Block::COPPER_CHEST.default_state.id;
    let flags = BlockFlags::NOTIFY_ALL;
    world.set_block_state(&pos, Block::CHEST.default_state.id, flags);
    let change = world
        .write_block_state_if(&pos, copper, flags, |_| true)
        .ok_or("missing chunk")?;

    // A second placement completes before the first write runs its removal callbacks.
    world.set_block_state(&pos, Block::AIR.default_state.id, flags);
    world.set_block_state(&pos, copper, flags);
    let replacement = Arc::new(ChestBlockEntity::new(pos));
    replacement.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
    world.add_block_entity(replacement);
    world.on_block_state_set(&pos, change, copper, flags);

    let live = world
        .get_live_block_entity(&pos)
        .ok_or("missing replacement")?;
    assert_eq!(
        live.get_inventory()
            .ok_or("missing inventory")?
            .get_stack(0)
            .item_count,
        5
    );
    let saved = chunk
        .pending_block_entities
        .lock()
        .unwrap()
        .get(&pos)
        .cloned()
        .ok_or("missing saved chest")?;
    assert_eq!(
        ChestBlockEntity::from_nbt(&saved, pos)
            .get_stack(0)
            .item_count,
        5
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delayed_removal_does_not_retire_a_new_heart() -> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::creaking_heart::CreakingHeartBlockEntity;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let position = BlockPos::new(8, 64, 8);
    let chunk_pos = position.chunk_position();
    let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    let heart = Block::CREAKING_HEART.default_state.id;
    let chest = Block::CHEST.default_state.id;
    world.set_block_state(&position, heart, BlockFlags::NOTIFY_ALL);
    let original = world
        .get_block_entity(&position)
        .ok_or("missing original heart")?;
    let replaced = world
        .write_block_state_if(&position, chest, BlockFlags::NOTIFY_ALL, |_| true)
        .ok_or("missing fixture chunk")?;
    assert_eq!(replaced.previous, heart);
    assert!(
        world
            .get_live_block_entity(&position)
            .is_some_and(|entity| entity.resource_location() == "minecraft:chest")
    );
    assert_eq!(
        world.set_block_state(&position, heart, BlockFlags::NOTIFY_ALL),
        chest
    );
    let newest = world
        .get_block_entity(&position)
        .ok_or("missing new heart")?;
    world.on_block_state_set(&position, replaced, chest, BlockFlags::NOTIFY_ALL);
    let newest = newest
        .as_any()
        .downcast_ref::<CreakingHeartBlockEntity>()
        .ok_or("wrong new type")?;
    assert!(newest.destroy_protector(&world, None, None, None));
    let original = original
        .as_any()
        .downcast_ref::<CreakingHeartBlockEntity>()
        .ok_or("wrong original type")?;
    assert!(!original.destroy_protector(&world, None, None, None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_veins_keep_order_across_a_missing_neighbor()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let edge = BlockPos::new(5, 64, 8);
    let inner = BlockPos::new(7, 64, 8);
    let order = [edge, inner, edge];
    for pos in [edge, inner] {
        chunk.set_block_absolute_y(pos.0.x as usize, 64, 8, Block::WATER.default_state.id);
    }
    chunk.custom_data.lock().unwrap().put(
        VeinRules::PENDING_VEINS,
        NbtTag::LongArray(order.map(|pos| pos.as_long()).to_vec()),
    );
    world
        .level
        .loaded_chunks
        .insert(edge.chunk_position(), chunk.clone());
    let visited = std::cell::RefCell::new(Vec::new());
    world.finish_chunk_veins(&chunk, |pos| visited.borrow_mut().push(pos));
    assert!(visited.borrow().is_empty());

    world
        .level
        .loaded_chunks
        .insert(Vector2::new(-1, 0), ChunkData::empty_sync(-1, 0));
    world.finish_chunk_veins(&chunk, |pos| visited.borrow_mut().push(pos));
    assert_eq!(visited.into_inner(), order);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_retries_an_owner_reserved_as_a_neighbor()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::WaterLikeProperties;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let source = Block::WATER.default_state.id;
    let first = BlockPos::new(8, 64, 0);
    let second = BlockPos::new(8, 64, -16);
    let owner = ChunkData::empty_sync(0, 0);
    let north = ChunkData::empty_sync(0, -1);
    let outlet = ChunkData::empty_sync(0, -2);
    for (chunk, pos) in [(&owner, first), (&north, second)] {
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk.clone());
        chunk.set_block_absolute_y(8, 64, 0, source);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
    }
    let loaded = Vector2::new(0, -2);
    world.finish_chunk_veins(&owner, |_| {
        // The last neighbor arrives while the first flow has north reserved.
        world.level.loaded_chunks.insert(loaded, outlet.clone());
        world.finish_generated_blocks(&FxHashSet::from_iter([loaded]));
        assert_eq!(
            world.get_block_state_id(&second.down()),
            Block::AIR.default_state.id
        );
    });
    world.finish_generated_blocks(&FxHashSet::default());
    let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
    assert_eq!(world.get_block_state_id(&second.down()), falling);
    assert!(
        north
            .custom_data
            .lock()
            .unwrap()
            .get_long_array(VeinRules::PENDING_VEINS)
            .is_none()
    );
    assert!(world.generation_retries.is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_rechecks_discharged_water_after_reload()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{
        BubbleColumnLikeProperties, SculkSensorLikeProperties, SculkShriekerLikeProperties,
        WaterLikeProperties,
    };
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let owner = Vector2::new(0, 0);
    let mut sensor = SculkSensorLikeProperties::default(&Block::SCULK_SENSOR);
    sensor.waterlogged = true;
    let sensor = sensor.to_state_id(&Block::SCULK_SENSOR);
    let mut shrieker = SculkShriekerLikeProperties::default(&Block::SCULK_SHRIEKER);
    shrieker.waterlogged = true;
    shrieker.can_summon = true;
    let shrieker = shrieker.to_state_id(&Block::SCULK_SHRIEKER);
    let source = Block::WATER.default_state.id;
    let east = WaterLikeProperties { level: 1 }.to_state_id(&Block::WATER);
    let bubble = BubbleColumnLikeProperties { drag: true }.to_state_id(&Block::BUBBLE_COLUMN);
    let magma = Block::MAGMA_BLOCK.default_state.id;
    let stone = Block::STONE.default_state.id;
    let sculk = Block::SCULK.default_state.id;
    // One save before the first fluid tick. Enclosed growths cannot get a
    // neighbor update from an outlet, so only shape processing schedules water.
    let cases = [
        (64, sensor, sculk, sensor, east),
        (68, shrieker, sculk, shrieker, east),
        (72, source, magma, bubble, east),
        (76, source, stone, source, east),
        (80, sensor, sculk, sensor, stone),
        (84, shrieker, sculk, shrieker, stone),
    ];
    let mut marks = Vec::new();
    for (y, initial, floor, _, outlet) in cases {
        chunk.set_block_absolute_y(8, y, 8, initial);
        chunk.set_block_absolute_y(8, y - 1, 8, floor);
        for (x, z) in [(7, 8), (8, 7), (8, 9)] {
            chunk.set_block_absolute_y(x, y, z, sculk);
        }
        if outlet == stone {
            chunk.set_block_absolute_y(9, y, 8, stone);
            chunk.set_block_absolute_y(8, y + 1, 8, stone);
        }
        marks.push(BlockPos::new(8, y, 8).as_long());
    }
    chunk
        .custom_data
        .lock()
        .unwrap()
        .put(VeinRules::PENDING_VEINS, NbtTag::LongArray(marks));
    let saved = chunk.internal_to_pump_bytes()?;
    let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
    world.level.loaded_chunks.insert(owner, resumed.clone());
    world.finish_generated_blocks(&FxHashSet::from_iter([owner]));
    for (y, _, _, expected, outlet) in cases {
        let pos = BlockPos::new(8, y, 8);
        assert_eq!(world.get_block_state_id(&pos), expected);
        assert_eq!(world.get_block_state_id(&pos.east()), outlet);
        if outlet == stone {
            assert!(world.is_fluid_tick_scheduled(&pos, &pumpkin_data::fluid::Fluid::WATER));
        }
    }
    world.finish_chunk_veins(&resumed, |_| panic!("already processed after loading"));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_resumes_after_neighbor_unload_without_ticking_twice()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::GlowLichenLikeProperties;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 0);
    let owner = pos.chunk_position();
    let neighbor = pos.north().chunk_position();
    let north = ChunkData::empty_sync(0, -1);
    north.set_block_absolute_y(8, 64, 15, Block::STONE.default_state.id);
    for (encode, retain, discharged) in [
        ChunkData::internal_to_bytes,
        ChunkData::internal_to_pump_bytes as fn(&ChunkData) -> _,
    ]
    .into_iter()
    .flat_map(|encode| {
        [
            (encode, true, false),
            (encode, false, false),
            (encode, false, true),
        ]
    }) {
        world.level.loaded_chunks.insert(neighbor, north.clone());
        let chunk = ChunkData::empty_sync(0, 0);
        let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
        wet.north = retain;
        wet.down = true;
        wet.waterlogged = true;
        let initial = if discharged {
            Block::WATER.default_state.id
        } else {
            wet.to_state_id(&Block::SCULK_VEIN)
        };
        chunk.set_block_absolute_y(8, 64, 0, initial);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        world.level.loaded_chunks.insert(owner, chunk.clone());
        world.finish_chunk_veins(&chunk, |target| {
            let water = &pumpkin_data::fluid::Fluid::WATER;
            world
                .block_registry
                .get_pumpkin_fluid(water.id)
                .unwrap()
                .on_scheduled_tick(&world, water, &target);
            world.level.loaded_chunks.remove(&neighbor);
        });
        wet.down = false;
        let supported = if retain {
            wet.to_state_id(&Block::SCULK_VEIN)
        } else {
            Block::WATER.default_state.id
        };
        assert_eq!(world.get_block_state_id(&pos), supported);
        assert_eq!(world.get_block(&pos.down()), &Block::WATER);
        let saved = encode(&chunk)?;
        world.level.loaded_chunks.remove(&owner);
        world.level.loaded_chunks.insert(neighbor, north.clone());
        let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
        world.level.loaded_chunks.insert(owner, resumed.clone());
        world.finish_chunk_veins(&resumed, |_| {
            panic!("flow already completed before unloading")
        });
        assert_eq!(
            world.get_block_state_id(&pos),
            if retain || discharged {
                supported
            } else {
                Block::AIR.default_state.id
            }
        );
        assert!(
            resumed
                .custom_data
                .lock()
                .unwrap()
                .get_long_array(VeinRules::PENDING_VEINS)
                .is_none()
        );
        if !retain {
            continue;
        }
        resumed.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        world.finish_chunk_veins(&resumed, |_| {
            resumed.set_block_absolute_y(8, 64, 0, Block::STONE.default_state.id);
        });
        assert_eq!(world.get_block(&pos), &Block::STONE);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_handles_partial_face_removal_and_discharge()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let pos = BlockPos::new(8, 64, 8);
    let owner = pos.chunk_position();
    world.level.loaded_chunks.insert(owner, chunk.clone());
    let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
    wet.waterlogged = true;
    wet.north = true;
    wet.down = true;
    let air = Block::AIR.default_state.id;
    let source = Block::WATER.default_state.id;
    let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
    for (initial, expected) in [(wet.to_state_id(&Block::SCULK_VEIN), air), (source, source)] {
        chunk.set_block_absolute_y(8, 64, 8, initial);
        chunk.set_block_absolute_y(8, 63, 8, air);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        world.finish_generated_blocks(&FxHashSet::from_iter([owner]));
        assert_eq!(world.get_block_state_id(&pos.down()), falling);
        assert_eq!(world.get_block_state_id(&pos), expected);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generated_wet_vein_defers_only_its_owner_unload() -> Result<(), Box<dyn std::error::Error>>
{
    use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;
    use std::{sync::atomic::Ordering, time::Duration};

    let folder = tempfile::tempdir()?;
    let pos = BlockPos::new(3960, 160, 2472);
    let owner = pos.chunk_position();
    let other = Vector2::new(owner.x + 1, owner.y);
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    set_test_ticket(&world, owner, true);
    set_test_ticket(&world, other, true);
    let chunk = world.level.get_or_fetch_chunk(owner, Arc::clone).await;
    world.level.get_or_fetch_chunk(other, |_| ()).await;
    let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
    wet.down = true;
    wet.waterlogged = true;
    chunk.set_block_absolute_y(8, 160, 8, wet.to_state_id(&Block::SCULK_VEIN));
    chunk.set_block_absolute_y(8, 159, 8, Block::AIR.default_state.id);
    chunk.custom_data.lock().unwrap().put(
        VeinRules::PENDING_VEINS,
        NbtTag::LongArray(vec![pos.as_long()]),
    );
    chunk.mark_dirty(true);

    // Pause after the fluid changes the world, before the final shape write.
    let (flowed, mut barrier) = tokio::sync::mpsc::unbounded_channel();
    let (resume, paused) = std::sync::mpsc::channel();
    let worker = world.clone();
    let flow = tokio::task::spawn_blocking(move || {
        worker.finish_chunk_veins(&chunk, |target| {
            let water = &pumpkin_data::fluid::Fluid::WATER;
            worker
                .block_registry
                .get_pumpkin_fluid(water.id)
                .unwrap()
                .on_scheduled_tick(&worker, water, &target);
            flowed.send(()).unwrap();
            paused.recv_timeout(Duration::from_secs(10)).unwrap();
        });
    });
    tokio::time::timeout(Duration::from_secs(5), barrier.recv())
        .await?
        .ok_or("missing water update")?;
    set_test_ticket(&world, owner, false);
    set_test_ticket(&world, other, false);
    world.level.should_unload.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&other)
    })
    .await?;
    assert!(world.level.is_chunk_loaded(&owner));
    resume.send(())?;
    flow.await?;
    wait_until(Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&owner)
    })
    .await?;
    server.shutdown().await;

    let reopened = crate::entity::ai::test_support::server(&folder).await?;
    let next = reopened
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing reopened overworld")?;
    set_test_ticket(&next, owner, true);
    let resumed = next.level.get_or_fetch_chunk(owner, Arc::clone).await;
    assert!(
        resumed
            .custom_data
            .lock()
            .unwrap()
            .get_long_array(VeinRules::PENDING_VEINS)
            .is_none()
    );
    assert_eq!(next.get_block_state_id(&pos), Block::AIR.default_state.id);
    assert_eq!(
        next.get_block_state_id(&pos.down()),
        WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER)
    );
    reopened.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_releases_neighbors_after_reservation_conflict()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(0, 64, 0);
    let owner = ChunkData::empty_sync(0, 0);
    let north = ChunkData::empty_sync(0, -1);
    let west = ChunkData::empty_sync(-1, 0);
    let corner = ChunkData::empty_sync(-1, -1);
    for chunk in [&owner, &corner, &west, &north] {
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(chunk.x, chunk.z), chunk.clone());
    }
    owner.set_block_absolute_y(0, 64, 0, Block::WATER.default_state.id);
    owner.custom_data.lock().unwrap().put(
        VeinRules::PENDING_VEINS,
        NbtTag::LongArray(vec![pos.as_long()]),
    );
    let conflict = world.level.reserve_vein_owner(&north).unwrap();
    world.finish_chunk_veins(&owner, |_| panic!("flow started without its neighbors"));
    assert!(world.level.reserve_vein_owner(&west).is_some());
    assert!(world.level.reserve_vein_owner(&corner).is_some());
    drop(conflict);

    let called = std::cell::Cell::new(false);
    world.finish_chunk_veins(&owner, |_| {
        assert!(world.level.reserve_vein_owner(&north).is_none());
        assert!(!called.replace(true));
    });
    assert!(called.get());
    assert!(world.level.reserve_vein_owner(&north).is_some());
    assert!(world.level.reserve_vein_owner(&owner).is_some());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_ticks_before_shape_update_after_neighbor_load()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 0);
    let owner = pos.chunk_position();
    let neighbor = pos.north().chunk_position();
    for hole in [true, false] {
        for retain in [true, false] {
            let chunk = ChunkData::empty_sync(0, 0);
            let mut vein = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
            vein.waterlogged = true;
            vein.down = hole || retain;
            vein.north = !hole || retain;
            let initial = vein.to_state_id(&Block::SCULK_VEIN);
            chunk.set_block_absolute_y(8, 64, 0, initial);
            let stone = Block::STONE.default_state.id;
            let air = Block::AIR.default_state.id;
            chunk.set_block_absolute_y(7, 64, 0, stone);
            chunk.set_block_absolute_y(8, 64, 1, stone);
            if !hole {
                chunk.set_block_absolute_y(8, 63, 0, stone);
                chunk.set_block_absolute_y(9, 63, 0, stone);
            }
            chunk.custom_data.lock().unwrap().put(
                VeinRules::PENDING_VEINS,
                NbtTag::LongArray(vec![pos.as_long()]),
            );
            world.level.loaded_chunks.insert(owner, chunk.clone());
            world.finish_generated_blocks(&FxHashSet::from_iter([owner]));
            assert_eq!(world.get_block_state_id(&pos), initial);
            assert_eq!(world.get_block_state_id(&pos.east()), air);

            let saved = chunk.internal_to_bytes()?;
            let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
            world.level.loaded_chunks.insert(owner, resumed.clone());
            let north = ChunkData::empty_sync(0, -1);
            if hole {
                north.set_block_absolute_y(8, 64, 15, stone);
            } else {
                north.set_block_absolute_y(8, 63, 15, stone);
            }
            world.level.loaded_chunks.insert(neighbor, north);
            let outlet = if hole { pos.down() } else { pos.east() };
            world.set_block_light_level(&outlet, 12);
            assert_eq!(world.get_block_light_level(&outlet), Some(12));
            world.forced_chunks.lock().unwrap().insert(neighbor);
            world.update_active_chunks();

            let water = WaterLikeProperties {
                level: if hole { 8 } else { 1 },
            }
            .to_state_id(&Block::WATER);
            vein.down = !hole;
            vein.north = hole;
            assert_eq!(
                world.get_block_state_id(&pos),
                if retain {
                    vein.to_state_id(&Block::SCULK_VEIN)
                } else {
                    air
                }
            );
            assert_eq!(
                world.get_block_state_id(&pos.down()),
                if hole { water } else { stone }
            );
            assert_eq!(
                world.get_block_state_id(&pos.north()),
                if hole { stone } else { water }
            );
            assert_eq!(
                world.get_block_state_id(&pos.east()),
                if hole { air } else { water }
            );
            world.level.light_engine.drain_queued(&world.level);
            assert_eq!(world.get_block_light_level(&outlet), Some(0));
            assert!(
                resumed
                    .custom_data
                    .lock()
                    .unwrap()
                    .get_long_array(VeinRules::PENDING_VEINS)
                    .is_none()
            );
            resumed.set_block_absolute_y(8, 64, 0, initial);
            world.finish_generated_blocks(&FxHashSet::from_iter([owner]));
            assert_eq!(world.get_block_state_id(&pos), initial);
            world.forced_chunks.lock().unwrap().remove(&neighbor);
            world.update_active_chunks();
            world.level.loaded_chunks.remove(&neighbor);
            world.level.loaded_chunks.remove(&owner);
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn heart_replacement_keeps_the_updated_furnace_state()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::FurnaceLikeProperties;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), chunk.clone());
    world.set_block_state(
        &pos,
        Block::CREAKING_HEART.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let detached = world.get_block_entity(&pos).ok_or("missing heart")?;
    let furnace = Block::FURNACE.default_state.id;
    let change = world
        .write_block_state_if(&pos, furnace, BlockFlags::NOTIFY_ALL, |_| true)
        .ok_or("missing chunk")?;
    let mut props = FurnaceLikeProperties::from_state_id(furnace);
    props.lit = true;
    let lit = props.to_state_id(&Block::FURNACE);
    world.set_block_state(&pos, lit, BlockFlags::NOTIFY_ALL);
    world.on_block_state_set(&pos, change, furnace, BlockFlags::NOTIFY_ALL);
    assert_eq!(world.get_block_state_id(&pos), lit);
    let placed = world.get_live_block_entity(&pos).ok_or("missing furnace")?;
    assert_eq!(placed.resource_location(), "minecraft:furnace");

    // A late migration snapshot must not restore the removed heart.
    world.update_block_entity(&detached);
    assert!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&pos)
            .is_none_or(|nbt| nbt.get_string("id") == Some(placed.resource_location()))
    );
    // A listener that placed a whole new furnace already initialized its inventory.
    world.set_block_state(
        &pos,
        Block::CREAKING_HEART.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let change = world
        .write_block_state_if(&pos, furnace, BlockFlags::NOTIFY_ALL, |_| true)
        .ok_or("missing chunk")?;
    world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
    world.set_block_state(&pos, lit, BlockFlags::NOTIFY_ALL);
    let nested = world
        .get_live_block_entity(&pos)
        .ok_or("missing nested furnace")?;
    world.on_block_state_set(&pos, change, furnace, BlockFlags::NOTIFY_ALL);
    assert!(
        world
            .get_live_block_entity(&pos)
            .is_some_and(|live| std::sync::Arc::ptr_eq(&live, &nested))
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn failed_summon_restores_the_original_skull_and_its_plugin_data()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::world::BlockFlags;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(7, 65, 8);
    let chunk = load_test_chunk(&world, pos);
    let skull = Block::WITHER_SKELETON_SKULL.default_state.id;
    world.set_block_state(&pos, skull, BlockFlags::NOTIFY_ALL);
    let original = world.get_live_block_entity(&pos).ok_or("missing skull")?;
    world.set_block_entity_custom_data(&pos, "test", "marker", pumpkin_nbt::tag::NbtTag::Int(42));
    let mut raw = pending_record(&chunk, pos).unwrap();
    raw.put_int("ForeignField", 73);
    raw.put_string("CustomName", "old".to_owned());
    raw.put_compound("profile", NbtCompound::new());
    raw.put_compound("BukkitValues", NbtCompound::new());
    chunk
        .pending_block_entities
        .lock()
        .unwrap()
        .insert(pos, raw);
    let other = pos.east();
    assert_eq!(world.get_block(&other), &Block::AIR);
    assert!(!world.clear_summon_blocks(&[(pos, skull), (other, skull)]));
    assert_eq!(world.get_block_state_id(&pos), skull);
    let restored = pending_record(&chunk, pos).unwrap();
    assert_eq!(restored.get_int("ForeignField"), Some(73));
    for key in ["CustomName", "profile", "BukkitValues"] {
        assert!(!restored.child_tags.contains_key(key));
    }
    assert!(
        world
            .get_live_block_entity(&pos)
            .is_some_and(|live| std::sync::Arc::ptr_eq(&live, &original))
    );
    assert_eq!(
        world.get_block_entity_custom_data(&pos, "test", "marker"),
        Some(pumpkin_nbt::tag::NbtTag::Int(42))
    );
    world.sync_block_entities_to_chunk(&chunk, true);
    let saved = pending_record(&chunk, pos).unwrap();
    assert_eq!(saved.get_int("ForeignField"), Some(73));
    for key in ["CustomName", "profile", "BukkitValues"] {
        assert!(!saved.child_tags.contains_key(key));
    }
    assert_eq!(
        pending_record(&chunk, pos).and_then(|tag| tag
            .get_compound("PumpkinCustomData")?
            .get_compound("test")?
            .get_int("marker")),
        Some(42)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn summon_updates_support_only_after_the_last_write_succeeds()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let arm = BlockPos::new(7, 65, 8);
    let other = BlockPos::new(9, 65, 8);
    world
        .level
        .loaded_chunks
        .insert(arm.chunk_position(), ChunkData::empty_sync(0, 0));
    let iron = Block::IRON_BLOCK.default_state.id;
    let torch = Block::TORCH.default_state.id;
    world.set_block_state(&arm, iron, BlockFlags::NOTIFY_ALL);
    world.set_block_state(&arm.up(), torch, BlockFlags::NOTIFY_ALL);
    let cells = [(arm, iron), (other, iron)];
    assert!(!world.clear_summon_blocks(&cells));
    assert_eq!(world.get_block_state_id(&arm), iron);
    assert_eq!(world.get_block_state_id(&arm.up()), torch);

    world.set_block_state(&other, iron, BlockFlags::NOTIFY_ALL);
    assert!(world.clear_summon_blocks(&cells));
    assert!(world.get_block_state(&arm.up()).is_air());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn heart_removal_updates_support_after_a_silent_replacement()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let above = BlockPos::new(8, 65, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    world.set_block_state(
        &pos,
        Block::CREAKING_HEART.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    world.set_block_state(
        &above,
        Block::TORCH.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let air = Block::AIR.default_state.id;
    let change = world
        .write_block_state_if(&pos, air, BlockFlags::NOTIFY_LISTENERS, |_| true)
        .ok_or("missing chunk")?;
    world.set_block_state(
        &pos,
        Block::CAVE_AIR.default_state.id,
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    assert_eq!(world.get_block(&above), &Block::TORCH);
    world.on_block_state_set(&pos, change, air, BlockFlags::NOTIFY_ALL);
    assert_eq!(world.get_block(&pos), &Block::CAVE_AIR);
    assert!(world.get_block_state(&above).is_air());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn suspended_creaking_releases_pending_home_ticket() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::{
        Entity, EntityBase,
        mob::{Mob, creaking::CreakingEntity},
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_world::chunk::ChunkData;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(0, 64, 0);
    let chunk = pos.chunk_position();
    let home = BlockPos::new(32, 64, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    world.level.mark_chunks_as_newly_watched(&[chunk]);
    let protector = CreakingEntity::new(Entity::new(
        world.clone(),
        pos.to_centered_f64(),
        &EntityType::CREAKING,
    ));
    protector.set_transient(home);
    let entities: [Arc<dyn EntityBase>; 1] = [protector.clone()];
    let mut active = rustc_hash::FxHashSet::default();
    active.insert(chunk);
    assert_eq!(world.tickable_entities(&entities, &active).len(), 1);
    assert!(!protector.prepare_mob_tick());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));

    active.clear();
    let other_folder = tempfile::tempdir()?;
    let other = crate::entity::ai::test_support::world(&other_folder);
    assert!(other.tickable_entities(&entities, &active).is_empty());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));
    other.level.shutdown().await;
    assert!(world.tickable_entities(&entities, &active).is_empty());
    assert!(world.level.is_chunk_retained(&chunk));
    assert!(!world.level.is_chunk_retained(&home.chunk_position()));

    active.insert(chunk);
    assert_eq!(world.tickable_entities(&entities, &active).len(), 1);
    assert!(!protector.prepare_mob_tick());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));
    protector.release_chunk_tickets();
    world.level.shutdown().await;
    Ok(())
}

async fn wait_for_entities(
    world: &super::World,
    chunk: Vector2<i32>,
) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !world.level.live_entity_chunk_positions().contains(&chunk) {
            tokio::task::yield_now().await;
        }
    })
    .await
}

#[tokio::test]
async fn pistons_finish_in_the_block_ticking_ring() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::{FacingExt, block_properties::StickyPistonLikeProperties};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    // Vanilla `shouldTickBlocksAt` reaches one chunk past entity ticking, for block events
    // and block entities.
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let active: Arc<rustc_hash::FxHashSet<_>> =
        Arc::new(std::iter::once(Vector2::new(0, 0)).collect());
    *world.active_chunks.write().map_err(|_| "active chunks")? = active.clone();
    let state = Block::PISTON.default_state.id;
    let facing = StickyPistonLikeProperties::from_state_id(state)
        .facing
        .to_block_direction();
    let (ring, beyond) = (BlockPos::new(24, 64, 8), BlockPos::new(40, 64, 8));
    for pos in [ring, beyond] {
        let chunk = pos.chunk_position();
        world
            .level
            .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        world.set_block_state(&pos, state, BlockFlags::empty());
        let power = pos.offset(facing.opposite().to_offset());
        world.set_block_state(
            &power,
            Block::REDSTONE_BLOCK.default_state.id,
            BlockFlags::empty(),
        );
        world.add_synced_block_event(pos, &Block::PISTON, 0, facing.to_index());
    }
    world.flush_synced_block_events();
    let waiting: Vec<_> = world
        .synced_block_event_queue
        .lock()
        .map_err(|_| "block events")?
        .iter()
        .map(|event| event.pos)
        .collect();
    assert_eq!(waiting, [beyond]);

    let head = ring.offset(facing.to_offset());
    assert_eq!(world.get_block(&head), &Block::MOVING_PISTON);
    assert!(world.block_entities_to_tick(&active).is_empty());
    wait_for_entities(&world, head.chunk_position()).await?;
    assert!(world.block_entities_to_tick(&active).is_empty());
    world
        .level
        .get_tick_data(&mut pumpkin_world::level::TickData::default(), &active, 0);
    for _ in 0..3 {
        let ticking = world.block_entities_to_tick(&active);
        world.moving_blocks.tick(&world, ticking.iter().collect());
    }
    assert_eq!(world.get_block(&head), &Block::PISTON_HEAD);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn saved_moving_blocks_resume_in_the_block_ticking_ring()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::chunk::ChunkData;

    // Vanilla creates the block entities of every loaded chunk, also in the ring.
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    world
        .forced_chunks
        .lock()
        .map_err(|_| "forced chunks")?
        .insert(Vector2::new(0, 0));
    world.update_active_chunks();

    let pos = BlockPos::new(24, 64, 8);
    let chunk = ChunkData::empty_sync(1, 0);
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", crate::world::PistonBlockEntity::ID.to_string());
    nbt.put_int("x", pos.0.x);
    nbt.put_int("y", pos.0.y);
    nbt.put_int("z", pos.0.z);
    chunk
        .pending_block_entities
        .lock()
        .map_err(|_| "block entities")?
        .insert(pos, nbt);
    world.level.insert_loaded_chunk(pos.chunk_position(), chunk);
    world
        .level
        .set_block_state(&pos, Block::MOVING_PISTON.default_state.id);
    world.update_active_chunks();

    let active = world
        .active_chunks
        .read()
        .map_err(|_| "active chunks")?
        .clone();
    assert!(!active.contains(&pos.chunk_position()));
    assert!(world.block_entities_to_tick(&active).is_empty());
    wait_for_entities(&world, pos.chunk_position()).await?;
    assert!(world.block_entities_to_tick(&active).is_empty());
    world
        .level
        .get_tick_data(&mut pumpkin_world::level::TickData::default(), &active, 0);
    let ticking = world.block_entities_to_tick(&active);
    assert_eq!(ticking.len(), 1);
    assert_eq!(ticking[0].get_position(), pos);
    for _ in 0..3 {
        let ticking = world.block_entities_to_tick(&active);
        world.moving_blocks.tick(&world, ticking.iter().collect());
    }
    assert_ne!(world.get_block(&pos), &Block::MOVING_PISTON);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn moving_block_keeps_its_entity_when_the_chunk_unloads()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::PistonBlockEntity;
    use pumpkin_data::BlockDirection;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk_pos = pos.chunk_position();
    let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
    let stone = Block::STONE.default_state;
    let is_saved = || {
        chunk
            .pending_block_entities
            .lock()
            .is_ok_and(|saved| saved.contains_key(&pos))
    };

    world.level.insert_loaded_chunk(chunk_pos, chunk.clone());
    world
        .level
        .set_block_state(&pos, Block::MOVING_PISTON.default_state.id);
    let moving = PistonBlockEntity::new(pos, stone, BlockDirection::Up, true, false);
    moving.current_progress.store(1.0);
    let moving = Arc::new(moving);
    world.add_block_entity(moving.clone());

    // The chunk unloads after the final state is worked out, before the conditional write.
    world.level.loaded_chunks.remove(&chunk_pos);
    assert!(!moving.complete(&world, stone.id, BlockFlags::NOTIFY_ALL));
    assert!(
        world
            .get_live_block_entity(&pos)
            .is_some_and(|live| std::ptr::addr_eq(live.as_ref(), moving.as_ref())),
        "the failed write detached the moving entity before the unload snapshot"
    );
    world.sync_block_entities_to_chunk(&chunk, true);
    assert!(is_saved(), "the saved moving block lost its entity");

    world.level.insert_loaded_chunk(chunk_pos, chunk.clone());
    world.restore_moving_blocks(chunk_pos);
    for _ in 0..3 {
        let live = world.get_live_block_entity(&pos);
        world.moving_blocks.tick(&world, live.iter().collect());
    }
    assert_eq!(world.get_block(&pos), &Block::STONE);
    assert!(!is_saved());
    assert!(world.get_live_block_entity(&pos).is_none());
    assert!(world.moving_blocks.is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn scheduled_ticks_load_entities_outside_player_view()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world;
    use pumpkin_world::{chunk::ChunkData, tick::TickPriority, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let pos = BlockPos::new(97, 64, 1);
    let chunk = pos.chunk_position();
    world
        .level
        .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    *world.active_chunks.write().map_err(|_| "active chunks")? =
        Arc::new(std::iter::once(chunk).collect());
    world.set_block_state(&pos, Block::OBSERVER.default_state.id, BlockFlags::empty());
    world.schedule_block_tick(&Block::OBSERVER, pos, 1, TickPriority::Normal);
    world.tick_chunks();
    assert!(world.is_block_tick_scheduled(&pos, &Block::OBSERVER));

    wait_for_entities(&world, chunk).await?;
    world.tick_chunks();
    let state = world.get_block_state_id(&pos);
    assert!(pumpkin_data::block_properties::ObserverLikeProperties::from_state_id(state).powered);
    *world.active_chunks.write().map_err(|_| "active chunks")? =
        Arc::new(std::iter::once(chunk.add_raw(1, 0)).collect());
    assert!(!world.entity_chunks_to_clean().contains(&chunk));
    *world.active_chunks.write().map_err(|_| "active chunks")? = Arc::default();
    assert!(world.entity_chunks_to_clean().contains(&chunk));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chunks_stay_loaded_while_scheduled_ticks_run() -> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::api::events::{EventPriority, block::block_physics::BlockPhysicsEvent};
    use pumpkin_world::{chunk::ChunkData, tick::TickPriority, world::BlockFlags};

    /// Records from inside the observer tick whether the scheduler may unload chunks.
    struct Probe(Arc<Mutex<Vec<bool>>>);

    impl EventRwHandler<BlockPhysicsEvent> for Probe {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.world.level.unloads_held());
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let pos = BlockPos::new(1, 64, 1);
    let chunk = pos.chunk_position();
    world
        .level
        .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    *world.active_chunks.write().map_err(|_| "active chunks")? =
        Arc::new(std::iter::once(chunk).collect());
    world
        .level
        .load_entity_chunk(chunk)
        .await
        .ok_or("entity chunk")?;
    world.set_block_state(&pos, Block::OBSERVER.default_state.id, BlockFlags::empty());
    let held = Arc::new(Mutex::new(Vec::new()));
    server.plugin_manager.register_blocking(
        Arc::new(Probe(held.clone())),
        EventPriority::Normal,
        None,
    );

    world.schedule_block_tick(&Block::OBSERVER, pos, 1, TickPriority::Normal);
    let recorded = || {
        held.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    };
    // Block ticks wait until the entity chunk is ready.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while recorded().is_empty() {
            world.tick_chunks();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await?;
    let held = recorded();
    assert!(
        held.iter().all(|&held| held),
        "unloads were allowed mid-dispatch"
    );
    assert!(!world.level.unloads_held());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn observer_pulse_survives_a_save_and_reload_mid_tick()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{load_entities, world as test_world};
    use crate::world::World;
    use pumpkin_data::block_properties::{Facing, ObserverLikeProperties};
    use pumpkin_world::{
        chunk::{ChunkData, format::anvil::SingleChunkDataSerializer},
        world::BlockFlags,
    };

    let pos = Vector2::new(0, 0);
    let target = BlockPos::new(1, 64, 1);
    let observer = BlockPos::new(1, 64, 2);
    let force = |world: &Arc<World>| {
        world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pos);
        world.update_active_chunks();
        load_entities(world, pos);
    };

    let saved = {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        world.level.loaded_chunks.insert(pos, chunk.clone());
        force(&world);
        let mut props = ObserverLikeProperties::default(&Block::OBSERVER);
        props.facing = Facing::North;
        world.set_block_state(&target, Block::STONE.default_state.id, BlockFlags::empty());
        world.set_block_state(
            &observer,
            props.to_state_id(&Block::OBSERVER),
            BlockFlags::empty(),
        );
        world.set_block_state(
            &target,
            Block::DIRT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        assert!(world.is_block_tick_scheduled(&observer, &Block::OBSERVER));
        // One of the two ticks passes, then the chunk is saved and the level closes.
        world.tick_chunks();
        assert!(world.is_block_tick_scheduled(&observer, &Block::OBSERVER));
        let saved = chunk.to_pump_bytes()?;
        world.level.shutdown().await;
        saved
    };

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let loaded = ChunkData::from_bytes(&saved, pos)?;
    world.level.insert_loaded_chunk(pos, Arc::new(loaded));
    // Takes the load notice, which registers the saved tick.
    force(&world);
    let trace: Vec<bool> = (0..6)
        .map(|_| {
            world.tick_chunks();
            ObserverLikeProperties::from_state_id(world.get_block_state_id(&observer)).powered
        })
        .collect();
    // The remaining tick runs first, then the 2 tick pulse ends.
    assert_eq!(trace, [true, true, false, false, false, false]);
    world.level.shutdown().await;
    Ok(())
}

fn activate_heart_chunk(world: &Arc<super::World>, chunk_pos: Vector2<i32>) {
    world
        .forced_chunks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(chunk_pos);
    world.update_active_chunks();
}

#[tokio::test]
async fn reloaded_heart_retry_runs_without_another_neighbor_update()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::load_entities;
    use pumpkin_data::block_properties::{
        Axis, CreakingHeartLikeProperties, CreakingHeartState, PaleOakWoodLikeProperties,
    };
    use pumpkin_world::{
        chunk::{ChunkData, format::anvil::SingleChunkDataSerializer},
        tick::TickPriority,
    };

    let pos = BlockPos::new(15, 64, 8);
    let chunk_pos = pos.chunk_position();
    let log = PaleOakWoodLikeProperties { axis: Axis::X }.to_state_id(&Block::PALE_OAK_LOG);
    let (drained, saved) = {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        let heart = CreakingHeartLikeProperties {
            axis: Axis::X,
            natural: true,
            creaking_heart_state: CreakingHeartState::Uprooted,
        };
        chunk.set_block_absolute_y(14, 64, 8, log);
        chunk.set_block_absolute_y(15, 64, 8, heart.to_state_id(&Block::CREAKING_HEART));
        world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
        load_entities(&world, chunk_pos);
        chunk.mark_dirty(false);
        world.level.schedule_persistent_block_tick(
            &Block::CREAKING_HEART,
            pos,
            1,
            TickPriority::Normal,
        );
        assert!(chunk.is_dirty());
        world.tick_chunks();
        let mut due = pumpkin_world::level::TickData::default();
        world
            .level
            .get_tick_data(&mut due, &std::iter::once(chunk_pos).collect(), 0);
        let [check] = due.block_ticks.as_slice() else {
            return Err("expected exactly one heart check".into());
        };
        assert_eq!(check.position, pos);
        assert_eq!(check.value, &Block::CREAKING_HEART);

        // The save worker clears dirty before serializing. Pause dispatch until
        // this snapshot has missed the drained check.
        chunk.mark_dirty(false);
        let snapshot = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
        assert!(!snapshot.block_ticks.is_scheduled(pos, check.value));
        assert!(!chunk.is_dirty());
        world
            .block_registry
            .get_pumpkin_block(check.value.id)
            .ok_or("missing heart behavior")?
            .on_scheduled_tick(crate::block::OnScheduledTickArgs {
                world: &world,
                block: check.value,
                state_id: world.get_block_state_id(&check.position),
                position: &check.position,
            });
        assert!(world.is_block_tick_scheduled(&pos, check.value));
        assert!(
            chunk.is_dirty(),
            "the retry must supersede the empty snapshot"
        );
        let saved = chunk.to_pump_bytes()?;
        world.level.shutdown().await;
        (snapshot, saved)
    };

    let retried = ChunkData::from_bytes(&saved, chunk_pos)?;
    assert!(
        retried
            .block_ticks
            .is_scheduled(pos, &Block::CREAKING_HEART)
    );
    for chunk in [drained, retried] {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        world
            .level
            .loaded_chunks
            .insert(chunk_pos, std::sync::Arc::new(chunk));
        activate_heart_chunk(&world, chunk_pos);
        load_entities(&world, chunk_pos);
        let active = rustc_hash::FxHashSet::from_iter([chunk_pos]);
        assert!(world.block_entities_to_tick(&active).is_empty());
        let neighbor = ChunkData::empty_sync(1, 0);
        neighbor.set_block_absolute_y(0, 64, 8, log);
        world
            .level
            .loaded_chunks
            .insert(pos.east().chunk_position(), neighbor);
        for _ in 0..20 {
            world.tick_chunks();
        }
        let state = CreakingHeartLikeProperties::from_state_id(world.get_block_state_id(&pos));
        assert_eq!(state.creaking_heart_state, CreakingHeartState::Dormant);
        let ticking = world.block_entities_to_tick(&active);
        assert_eq!(ticking.len(), 1);
        assert_eq!(ticking[0].get_position(), pos);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn recovered_natural_heart_ticks_without_a_block_entity_lookup()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{CreakingHeartLikeProperties, CreakingHeartState};
    use pumpkin_nbt::Nbt;
    use pumpkin_world::chunk::{
        ChunkData,
        format::anvil::{SingleChunkDataSerializer, WORLD_DATA_VERSION},
    };

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk_pos = Vector2::new(0, 0);
    let position = BlockPos::new(8, 64, 8);
    let mut legacy = NbtCompound::new();
    legacy.put_int("DataVersion", WORLD_DATA_VERSION);
    legacy.put_int("xPos", chunk_pos.x);
    legacy.put_int("zPos", chunk_pos.y);
    legacy.put_int("yPos", 0);
    legacy.put_string("Status", "minecraft:full".to_string());
    let mut section = NbtCompound::new();
    section.put_int("Y", 4);
    legacy.put_list(
        "sections",
        vec![pumpkin_nbt::tag::NbtTag::Compound(section)],
    );
    let chunk = ChunkData::from_bytes(&Nbt::from(legacy).write(), chunk_pos)?;
    let mut props = CreakingHeartLikeProperties::default(&Block::CREAKING_HEART);
    props.creaking_heart_state = CreakingHeartState::Dormant;
    props.natural = true;
    let state = props.to_state_id(&Block::CREAKING_HEART);
    chunk.set_block_absolute_y(8, 64, 8, state);
    let chunk = std::sync::Arc::new(chunk);
    assert!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    );
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    assert_eq!(world.get_block_state_id(&position), state);
    assert_eq!(world.get_block(&position.up()), &Block::AIR);
    assert_eq!(world.get_block(&position.down()), &Block::AIR);

    activate_heart_chunk(&world, chunk_pos);
    let heart = world
        .block_entities
        .get(&chunk_pos)
        .and_then(|entities| entities.get(&position).cloned())
        .ok_or("migration must register the heart before any lookup")?;
    let active = rustc_hash::FxHashSet::from_iter([chunk_pos]);
    assert_eq!(world.block_entities_to_tick(&active).len(), 1);
    heart.tick(&world);
    heart.tick(&world);
    assert!(world.block_entities_to_tick(&active).is_empty());
    let updated = world.get_block_state_id(&position);
    assert_eq!(
        CreakingHeartLikeProperties::from_state_id(updated).creaking_heart_state,
        CreakingHeartState::Uprooted
    );
    world.level.shutdown().await;
    Ok(())
}

#[test]
fn merge_entity_records_replaces_everything_in_a_live_chunk() {
    let stale = Uuid::from_u128(1);
    let fresh = Uuid::from_u128(2);
    let mut data = vec![record(Some(stale), "minecraft:piglin")];

    merge_entity_records(
        &mut data,
        true,
        vec![record(Some(fresh), "minecraft:zombie")],
    );

    assert_eq!(ids(&data), ["minecraft:zombie"]);
    assert_eq!(data[0].get_uuid("UUID"), Some(fresh));
}

#[test]
fn merge_entity_records_empties_a_live_chunk_with_no_entities_left() {
    let mut data = vec![
        record(Some(Uuid::from_u128(1)), "minecraft:piglin"),
        record(Some(Uuid::from_u128(2)), "minecraft:zombie"),
    ];

    merge_entity_records(&mut data, true, Vec::new());

    assert!(data.is_empty());
}

#[test]
fn merge_entity_records_keeps_unspawned_records_of_a_dormant_chunk() {
    let dormant = Uuid::from_u128(1);
    let mut data = vec![record(Some(dormant), "minecraft:piglin")];

    merge_entity_records(
        &mut data,
        false,
        vec![record(Some(Uuid::from_u128(2)), "minecraft:zombie")],
    );

    assert_eq!(ids(&data), ["minecraft:piglin", "minecraft:zombie"]);
}

#[test]
fn merge_entity_records_replaces_a_same_uuid_record_of_a_dormant_chunk() {
    let shared = Uuid::from_u128(1);
    let mut data = vec![
        record(Some(shared), "minecraft:piglin"),
        record(Some(Uuid::from_u128(2)), "minecraft:zombie"),
    ];

    merge_entity_records(
        &mut data,
        false,
        vec![record(Some(shared), "minecraft:hoglin")],
    );

    assert_eq!(ids(&data), ["minecraft:zombie", "minecraft:hoglin"]);
    assert_eq!(
        data.iter()
            .filter(|r| r.get_uuid("UUID") == Some(shared))
            .count(),
        1
    );
}

#[test]
fn merge_entity_records_never_matches_a_record_without_a_uuid() {
    let mut data = vec![record(None, "minecraft:piglin")];

    merge_entity_records(&mut data, false, vec![record(None, "minecraft:zombie")]);

    assert_eq!(ids(&data), ["minecraft:piglin", "minecraft:zombie"]);
}

#[test]
fn merge_entity_records_is_idempotent_on_a_dormant_chunk() {
    let uuid = Uuid::from_u128(1);
    let mut data = Vec::new();

    for _ in 0..3 {
        merge_entity_records(
            &mut data,
            false,
            vec![record(Some(uuid), "minecraft:piglin")],
        );
    }

    assert_eq!(ids(&data), ["minecraft:piglin"]);
}

#[test]
fn a_shapeless_block_never_stops_a_ray() {
    // The ray always starts inside a block, usually air, and that block must not
    // count as a hit or every raycast would stop where it began.
    let pos = BlockPos::new(10, 64, 10);
    let from = pumpkin_util::math::vector3::Vector3::new(10.5, 64.5, 10.5);
    let to = pumpkin_util::math::vector3::Vector3::new(20.5, 64.5, 10.5);

    assert!(super::World::clip_outline_shapes(Block::AIR.default_state, &pos, from, to).is_none());
    assert!(
        super::World::clip_outline_shapes(Block::STONE.default_state, &pos, from, to).is_some()
    );
}

#[test]
fn bedrock_block_breaking_rate_uses_progress_per_tick() {
    assert_eq!(bedrock_block_breaking_rate(0.0), 0);
    assert_eq!(bedrock_block_breaking_rate(1.0 / 30.0), 2_184);
    assert_eq!(bedrock_block_breaking_rate(1.0), 65_535);
}

#[test]
fn bedrock_double_chest_block_actor_identifies_pair_and_lead() {
    let position = BlockPos::new(5, 64, 7);
    let properties = ChestLikeProperties {
        facing: HorizontalFacing::North,
        r#type: ChestType::Right,
        waterlogged: false,
    };
    let actor = bedrock_chest_block_actor(properties.to_state_id(&Block::CHEST), position).unwrap();

    assert_eq!(actor.get_int("pairx"), Some(4));
    assert_eq!(actor.get_int("pairz"), Some(7));
    assert_eq!(actor.get_bool("pairlead"), Some(true));
}

#[test]
fn game_rules_registry() {
    use pumpkin_data::game_rules::{GameRule, GameRuleRegistry, GameRuleValue};

    let mut registry = GameRuleRegistry::default();
    match registry.get(&GameRule::KeepInventory) {
        GameRuleValue::Bool(v) => assert!(!v),
        GameRuleValue::Int(_) => panic!("expected bool"),
    }

    match registry.get_mut(&GameRule::KeepInventory) {
        GameRuleValue::Bool(v) => *v = true,
        GameRuleValue::Int(_) => panic!("expected bool"),
    }

    match registry.get(&GameRule::KeepInventory) {
        GameRuleValue::Bool(v) => assert!(v),
        GameRuleValue::Int(_) => panic!("expected bool"),
    }

    match registry.get(&GameRule::RandomTickSpeed) {
        GameRuleValue::Int(v) => assert_eq!(*v, 3),
        GameRuleValue::Bool(_) => panic!("expected int"),
    }

    match registry.get_mut(&GameRule::RandomTickSpeed) {
        GameRuleValue::Int(v) => *v = 20,
        GameRuleValue::Bool(_) => panic!("expected int"),
    }

    match registry.get(&GameRule::RandomTickSpeed) {
        GameRuleValue::Int(v) => assert_eq!(*v, 20),
        GameRuleValue::Bool(_) => panic!("expected int"),
    }
}

#[tokio::test]
async fn listener_collision_changes_in_ticking_chunks_invalidate_nearby_routes()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity,
        ai::{
            pathfinder::{Navigator, node::Node, path::Path},
            test_support::world,
        },
        passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .world_age = 21;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    cow.mob_entity.set_no_ai(true);
    let mut route = Path::new(
        vec![
            Node::new(BlockPos::new(0, 64, 0)),
            Node::new(BlockPos::new(4, 64, 0)),
            Node::new(BlockPos::new(8, 64, 0)),
        ],
        BlockPos::new(8, 64, 0),
        true,
    );
    route.set_next_node_index(1);
    {
        let mut nav = cow
            .mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *nav = Navigator::flying();
        nav.move_to_path(Some(route), 1.0, &cow.mob_entity.living_entity)
    };
    world.entities.store(Arc::new(vec![cow.clone()]));
    let next_node_index = || {
        cow.mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_path()
            .map(Path::get_next_node_index)
    };
    let near = BlockPos::new(4, 64, 0);
    let flags = BlockFlags::NOTIFY_LISTENERS
        | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
        | BlockFlags::UPDATE_KNOWN_SHAPE;
    world.set_block_state(&near, Block::STONE.default_state.id, flags);
    assert_eq!(next_node_index(), Some(1));
    world
        .forced_chunks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(chunk);
    world.update_active_chunks();
    world.set_block_state(&near, Block::DIRT.default_state.id, flags);
    world.set_block_state(
        &near,
        Block::AIR.default_state.id,
        flags & !BlockFlags::NOTIFY_LISTENERS,
    );
    world.set_block_state(
        &BlockPos::new(15, 64, 0),
        Block::STONE.default_state.id,
        flags,
    );
    assert_eq!(next_node_index(), Some(1));
    world.set_block_state(&near, Block::STONE.default_state.id, flags);
    let index = next_node_index();
    world.level.shutdown().await;
    assert_eq!(index, Some(0));
    assert!(cow.mob_entity.is_no_ai());
    Ok(())
}

#[tokio::test]
async fn unwatched_worldgen_entity_survives_unload() -> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(352.5, 64.0, -43.5),
        &EntityType::COW,
    ));
    let pos = cow.get_entity().chunk_pos.load();
    let uuid = cow.get_entity().entity_uuid;
    world.spawn_entity_non_save(cow);
    *world.active_chunks.write().map_err(|_| "active chunks")? =
        std::sync::Arc::new(std::iter::once(pos).collect());
    assert!(world.entity_chunks_to_clean().is_empty());
    world.remove_entities_in_chunks([pos]).await;
    assert_eq!(world.entities.load().len(), 1);
    *world.active_chunks.write().map_err(|_| "active chunks")? = std::sync::Arc::default();

    let chunks = world.entity_chunks_to_clean();
    world.remove_entities_in_chunks(&chunks).await;
    world.level.clean_entity_chunks(&chunks);
    assert!(world.entities.load().is_empty());
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let chunk = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened.activate_entity_chunk(&chunk).unwrap_or_default();
    assert!(matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == uuid));
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn removed_entity_leaves_its_team_and_scores() -> Result<(), Box<dyn std::error::Error>> {
    use crate::command::argument_types::entity_selector::EntitySelectorPredicate;
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use crate::world::scoreboard::{CollisionRule, NameTagVisibility, ScoreboardObjective, Team};
    use pumpkin_data::entity::EntityType;
    use pumpkin_protocol::java::client::play::RenderType;
    use pumpkin_util::{
        math::{bounds::IntBounds, vector3::Vector3},
        text::{TextComponent, color::NamedColor},
    };

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    world.spawn_entity_non_save(cow.clone());
    let name = cow.get_scoreboard_name();
    let scoreboard = || {
        world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    scoreboard().add_team(
        &*world,
        Team {
            name: "red".to_string(),
            display_name: TextComponent::text("red"),
            options: 0,
            nametag_visibility: NameTagVisibility::Always,
            collision_rule: CollisionRule::Always,
            color: Some(NamedColor::Red),
            death_message_visibility: NameTagVisibility::Always,
            player_prefix: TextComponent::empty(),
            player_suffix: TextComponent::empty(),
            players: vec![name.clone()],
        },
    );
    scoreboard().add_objective(
        &*world,
        ScoreboardObjective::new(
            "points",
            TextComponent::text("points"),
            RenderType::Integer,
            None,
            crate::world::scoreboard::ObjectiveCriterion::Dummy,
        ),
    );
    scoreboard().set_score_value(&*world, name.clone(), "points", 3);
    let matches_score = |objective: &str, value| {
        EntitySelectorPredicate::Scores(
            [(objective.to_owned(), IntBounds::new(value, value))].into(),
        )
        .test(cow.as_ref())
    };
    assert!(matches_score("points", 3));
    assert!(!matches_score("missing", 0));
    assert!(EntitySelectorPredicate::Team("red".to_owned(), false).test(cow.as_ref()));
    assert!(!EntitySelectorPredicate::Team(String::new(), false).test(cow.as_ref()));
    let score_before = scoreboard().get_score_value(&name, "points");
    world.remove_entity(cow.as_ref());
    let in_team = scoreboard().get_entity_team(&name).is_some();
    let score = scoreboard().get_score_value(&name, "points");
    world.level.shutdown().await;
    assert!(!in_team);
    assert_eq!((score_before, score), (Some(3), None));
    Ok(())
}

#[tokio::test]
async fn watching_during_entity_unload_restores_mobs_once() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    let pos = cow.get_entity().chunk_pos.load();
    let uuid = cow.get_entity().entity_uuid;
    world.spawn_entity_non_save(cow);

    let save = world.dimension_data_save_lock.lock().await;
    let mut unload = std::pin::pin!(world.remove_entities_in_chunks([pos]));
    assert!(futures::poll!(&mut unload).is_pending());
    assert!(
        world
            .entities
            .load()
            .iter()
            .any(|e| e.get_entity().entity_uuid == uuid)
    );
    drop(save);

    // Pause the unload at the first read of the uncached entity chunk.
    assert!(futures::poll!(&mut unload).is_pending());
    world.level.mark_chunks_as_newly_watched(&[pos]);
    world.level.spawn_entity_generation(pos);
    let chunk = world
        .level
        .get_entity_chunk_sync(&pos)
        .ok_or("missing chunk")?;
    world.activate_entity_chunk(&chunk);
    unload.await;

    assert!(
        matches!(&world.entities.load()[..], [entity] if entity.get_entity().entity_uuid == uuid)
    );
    assert!(world.activate_entity_chunk(&chunk).is_none());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn repeated_entity_unload_preserves_saved_records() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    world.level.mark_chunks_as_newly_watched(&[pos]);
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    let uuid = cow.get_entity().entity_uuid;
    world.entities.store(Arc::new(vec![cow]));

    let unwatched = world.level.mark_chunks_as_not_watched([pos]);
    assert_eq!(unwatched, [pos]);
    world.remove_entities_in_chunks(&unwatched).await;
    world.level.clean_entity_chunks(&unwatched);

    // The writer cannot evict the chunk before this synchronous sweep.
    let cached = world.level.clean_memory();
    assert!(cached.contains(&pos));
    world.remove_entities_in_chunks(&cached).await;
    world.level.clean_entity_chunks(&cached);
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let preserved = {
        let records = saved
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        matches!(&records[..], [record] if record.get_uuid("UUID") == Some(uuid))
    };
    reopened.level.shutdown().await;

    assert!(preserved);
    Ok(())
}

#[tokio::test]
async fn removal_clears_brain_memories_after_unload_serialization()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, RemovalReason,
        ai::{
            brain::memory::{GlobalPos, types},
            test_support::world,
        },
        passive::cow::CowEntity,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use std::sync::Arc;
    for unload in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        cow.mob_entity.with_brain(cow.as_ref(), |brain| {
            brain.register_memory(types::HOME.id());
            brain.set(
                types::HOME,
                GlobalPos::new(&Dimension::OVERWORLD, BlockPos::new(3, 64, 4)),
            );
        });
        world.entities.store(Arc::new(vec![cow.clone()]));
        if unload {
            world.remove_entities_in_chunks([Vector2::new(0, 0)]).await;
            let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;
            let saved_home = {
                let records = chunk
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                records
                    .first()
                    .and_then(|record| record.get_compound("Brain"))
                    .and_then(|brain| brain.get_compound("memories"))
                    .is_some_and(|memories| memories.get(types::HOME.id().name()).is_some())
            };
            assert!(saved_home);
            assert!(cow.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedToChunk));
            cow.get_entity().remove();
            assert!(cow.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedToChunk));
        } else {
            cow.get_entity().remove();
        }
        let retained_memory = cow.mob_entity.with_brain(cow.as_ref(), |brain| {
            brain.has_memory_value(types::HOME.id())
        });
        assert!(!retained_memory);
        assert!(cow.get_entity().is_removed());
        assert!(world.get_entity_by_id(cow.get_entity().entity_id).is_none());
        world.level.shutdown().await;
    }
    Ok(())
}
#[tokio::test]
async fn removing_a_wither_clears_its_bossbar_registration_without_dropping_loot()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, ai::test_support::world, boss::wither::WitherEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;
    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let wither = WitherEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.0, 64.0, 0.0),
        &EntityType::WITHER,
    ));
    wither
        .bossbar_players
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(std::sync::Weak::new());
    world.entities.store(Arc::new(vec![wither.clone()]));
    wither.get_entity().remove();
    let empty = wither
        .bossbar_players
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty();
    let no_entities = world.entities.load().is_empty();
    world.level.shutdown().await;
    assert!(empty);
    assert!(no_entities);
    Ok(())
}

#[test]
fn natural_spawn_cap_uses_fixed_eight_chunk_radius() {
    assert_eq!(
        natural_spawn_chunk_count([Vector2::new(0, 0)].into_iter()),
        289
    );
    assert_eq!(
        natural_spawn_chunk_count([Vector2::new(0, 0), Vector2::new(1, 0)].into_iter()),
        306
    );
}

#[test]
fn natural_spawn_chunk_cache_invalidates_when_players_move() {
    let mut cache = NaturalSpawnChunkCache::default();
    assert_eq!(cache.count(vec![Vector2::new(0, 0)]), 289);
    assert_eq!(
        cache.count(vec![Vector2::new(0, 0), Vector2::new(1, 0)]),
        306
    );
    assert_eq!(cache.count(vec![Vector2::new(1, 0)]), 289);
}

#[tokio::test]
async fn passive_cadence_selects_persistent_categories_by_world_age()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::natural_spawner::SpawnState;
    use pumpkin_data::entity::MobCategory;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let mut state = SpawnState::empty();
    state.set_spawnable_chunk_count(289);

    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .load_from(400, 1);
    let categories = spawn_list_for_tick(&world, &state, true, false);
    assert!(
        !categories
            .iter()
            .any(|category| category.id == MobCategory::CREATURE.id)
    );

    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .load_from(1, 400);
    let categories = spawn_list_for_tick(&world, &state, true, false);
    assert!(
        categories
            .iter()
            .any(|category| category.id == MobCategory::CREATURE.id)
    );

    world.level.shutdown().await;
    Ok(())
}

async fn wait_until(
    timeout: std::time::Duration,
    mut condition: impl FnMut() -> bool,
) -> Result<(), &'static str> {
    let deadline = std::time::Instant::now() + timeout;
    while !condition() {
        if std::time::Instant::now() >= deadline {
            return Err("timed out waiting for chunk operation");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Ok(())
}

fn set_test_ticket(world: &super::World, chunk_pos: Vector2<i32>, add: bool) {
    use pumpkin_world::chunk_system::ChunkLoading;

    let mut loading = world
        .level
        .chunk_loading
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if add {
        loading.add_ticket(chunk_pos, ChunkLoading::FULL_CHUNK_LEVEL);
    } else {
        loading.remove_ticket(chunk_pos, ChunkLoading::FULL_CHUNK_LEVEL);
    }
    loading.send_change();
}

struct PausedSnapshot {
    value: std::sync::atomic::AtomicI32,
    captured: std::sync::mpsc::Sender<()>,
    resume: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl crate::block::entities::BlockEntity for PausedSnapshot {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let value = self.value.load(std::sync::atomic::Ordering::Relaxed);
        let resume = self.resume.lock().unwrap().take();
        if let Some(resume) = resume {
            self.captured.send(()).unwrap();
            resume
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        }
        nbt.put_int("value", value);
    }

    fn from_nbt(_: &NbtCompound, _: BlockPos) -> Self {
        panic!("the snapshot fixture is never loaded")
    }

    fn resource_location(&self) -> &'static str {
        crate::block::entities::chest::ChestBlockEntity::ID
    }

    fn get_position(&self) -> BlockPos {
        BlockPos::new(1, 64, 1)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[tokio::test]
async fn stale_block_entity_snapshot_cannot_undo_a_save_or_removal()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::BlockEntity;
    use pumpkin_world::level::ChunkSaveHook;
    use std::{
        sync::{Arc, Mutex, atomic::AtomicI32, atomic::Ordering::Relaxed, mpsc},
        time::Duration,
    };

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(1, 64, 1);
    let chunk = load_test_chunk(&world, pos);
    let (captured_tx, captured_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let entity = Arc::new(PausedSnapshot {
        value: AtomicI32::new(1),
        captured: captured_tx,
        resume: Mutex::new(None),
    });
    let entities: [Arc<dyn BlockEntity>; 1] = [entity.clone()];
    chunk.set_block_absolute_y(1, 64, 1, Block::CHEST.default_state.id);
    world.add_block_entity(entity.clone());
    *entity.resume.lock().unwrap() = Some(resume_rx);
    std::thread::scope(|scope| {
        scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        entity.value.store(2, Relaxed);
        world.write_block_entities_to_chunk(&chunk, &entities);
        resume_tx.send(()).unwrap();
    });
    assert_eq!(
        pending_record(&chunk, pos).and_then(|tag| tag.get_int("value")),
        Some(2)
    );

    let (resume_tx, resume_rx) = mpsc::channel();
    *entity.resume.lock().unwrap() = Some(resume_rx);
    std::thread::scope(|scope| {
        scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        world.remove_block_entity(&pos);
        resume_tx.send(()).unwrap();
    });
    assert!(pending_record(&chunk, pos).is_none());
    assert!(world.get_existing_block_entity(&pos).is_none());

    // Rollback reinstalls the exact same Arc. A snapshot taken before the
    // clear must retry even though the owner still matches.
    world.add_block_entity(entity.clone());
    let (resume_tx, resume_rx) = mpsc::channel();
    *entity.resume.lock().unwrap() = Some(resume_rx);
    std::thread::scope(|scope| {
        scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        entity.value.store(7, Relaxed);
        let state = Block::CHEST.default_state.id;
        assert!(!world.clear_summon_blocks(&[(pos, state), (pos.east(), state)]));
        resume_tx.send(()).unwrap();
    });
    assert_eq!(
        pending_record(&chunk, pos).and_then(|tag| tag.get_int("value")),
        Some(7)
    );

    // A snapshot can retain the chunk after the scheduler unpublishes it.
    chunk.mark_dirty(true);
    let (resume_tx, resume_rx) = mpsc::channel();
    *entity.resume.lock().unwrap() = Some(resume_rx);
    std::thread::scope(|scope| {
        scope.spawn(|| world.before_chunk_save(&chunk, false));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        entity.value.store(3, Relaxed);
        world
            .level
            .loaded_chunks
            .remove(&pos.chunk_position())
            .unwrap();
        world.before_chunk_save(&chunk, true);
        assert!(world.get_live_block_entity(&pos).is_none());
        entity.value.store(4, Relaxed);
        resume_tx.send(()).unwrap();
    });
    assert_eq!(
        pending_record(&chunk, pos).and_then(|tag| tag.get_int("value")),
        Some(3)
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_entity_save_refreshes_hopper_and_spawner_countdowns()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{hopper::HopperBlockEntity, mob_spawner::MobSpawnerBlockEntity};
    use pumpkin_world::chunk::ChunkData;
    use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());

    let hopper_pos = BlockPos::new(1, 64, 1);
    let hopper = Arc::new(HopperBlockEntity::new(hopper_pos));
    hopper.cooldown_time.store(8, Relaxed);
    chunk.set_block_absolute_y(1, 64, 1, Block::HOPPER.default_state.id);
    world.add_block_entity(hopper.clone());

    let spawner_pos = BlockPos::new(2, 64, 1);
    let spawner = Arc::new(MobSpawnerBlockEntity::new(spawner_pos, None));
    spawner.delay.store(200, Relaxed);
    chunk.set_block_absolute_y(2, 64, 1, Block::SPAWNER.default_state.id);
    world.add_block_entity(spawner.clone());

    world.sync_block_entities_to_chunk(&chunk, false);
    chunk.mark_dirty(false);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert!(!chunk.is_dirty(), "unchanged countdowns should stay clean");

    hopper.cooldown_time.store(7, Relaxed);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&hopper_pos)
            .and_then(|nbt| nbt.get_int("TransferCooldown")),
        Some(7)
    );
    chunk.mark_dirty(false);

    spawner.delay.store(100, Relaxed);
    world.sync_block_entities_to_chunk(&chunk, true);
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&spawner_pos)
            .and_then(|nbt| nbt.get_short("Delay")),
        Some(100)
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_entity_save_refreshes_moving_block_progress()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::piston::PistonBlockEntity;
    use pumpkin_data::{Block, BlockDirection};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());

    let pos = BlockPos::new(1, 64, 1);
    chunk.set_block_absolute_y(1, 64, 1, Block::MOVING_PISTON.default_state.id);
    let moving = Arc::new(PistonBlockEntity::new(
        pos,
        Block::STONE.default_state,
        BlockDirection::Up,
        true,
        false,
    ));
    world.add_block_entity(moving.clone());

    world.sync_block_entities_to_chunk(&chunk, false);
    chunk.mark_dirty(false);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert!(!chunk.is_dirty(), "unchanged progress should stay clean");

    moving.last_progress.store(0.5);
    world.sync_block_entities_to_chunk(&chunk, true);
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&pos)
            .and_then(|nbt| nbt.get_float("progress")),
        Some(0.5)
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_entity_save_refreshes_changed_timers_and_custom_data()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{
        BlockEntity, furnace::FurnaceBlockEntity,
        furnace_like_block_entity::CookingBlockEntityBase, jukebox::JukeboxBlockEntity,
    };
    use pumpkin_data::{
        Block, block_properties::JukeboxLikeProperties, item::Item, item_stack::ItemStack,
    };
    use pumpkin_inventory::Inventory;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::chunk::ChunkData;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk_pos = Vector2::new(0, 0);
    let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
    world.level.loaded_chunks.insert(chunk_pos, chunk.clone());

    let furnace_pos = BlockPos::new(1, 64, 1);
    let furnace = Arc::new(FurnaceBlockEntity::new(furnace_pos));
    furnace.set_stack(0, ItemStack::new(1, &Item::RAW_IRON));
    furnace.set_lit_time_remaining(30);
    chunk.set_block_absolute_y(1, 64, 1, Block::FURNACE.default_state.id);
    world.add_block_entity(furnace.clone());

    let jukebox_pos = BlockPos::new(2, 64, 1);
    let mut playing = NbtCompound::new();
    let disc = ItemStack::new(1, &Item::MUSIC_DISC_13)
        .to_nbt()
        .ok_or("missing disc NBT")?;
    playing.put("RecordItem", disc);
    playing.put_long("ticks_since_song_started", 1);
    let jukebox = Arc::new(JukeboxBlockEntity::from_nbt(&playing, jukebox_pos));
    let mut jukebox_props = JukeboxLikeProperties::default(&Block::JUKEBOX);
    jukebox_props.has_record = true;
    chunk.set_block_absolute_y(2, 64, 1, jukebox_props.to_state_id(&Block::JUKEBOX));
    world.add_block_entity(jukebox.clone());

    world.sync_block_entities_to_chunk(&chunk, false);
    chunk.mark_dirty(false);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert!(!chunk.is_dirty(), "unchanged entities should stay clean");

    let saved = |pos: BlockPos| {
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&pos)
            .cloned()
            .ok_or("missing saved block entity")
    };

    furnace.tick(&world);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        saved(furnace_pos)?.get_short("lit_time_remaining"),
        Some(29)
    );
    assert_eq!(saved(furnace_pos)?.get_short("cooking_time_spent"), Some(1));
    chunk.mark_dirty(false);

    jukebox.tick(&world);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        saved(jukebox_pos)?.get_long("ticks_since_song_started"),
        Some(2)
    );
    chunk.mark_dirty(false);

    world.set_block_entity_custom_data(&furnace_pos, "test", "value", NbtTag::Int(42));
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        saved(furnace_pos)?
            .get_compound("PumpkinCustomData")
            .and_then(|data| data.get_compound("test"))
            .and_then(|data| data.get_int("value")),
        Some(42)
    );
    chunk.mark_dirty(false);

    world.remove_block_entity_custom_data(&furnace_pos, "test", "value");
    world.sync_block_entities_to_chunk(&chunk, true);
    assert!(
        saved(furnace_pos)?
            .get_compound("PumpkinCustomData")
            .is_none()
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chest_items_survive_chunk_unload_after_clean_save()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let chunk_pos = Vector2::new(0, 0);
    let chest_pos = BlockPos::new(2, 64, 3);

    set_test_ticket(&world, chunk_pos, true);
    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

    world.set_block_state(
        &chest_pos,
        Block::CHEST.default_state.id,
        BlockFlags::empty(),
    );
    let chest = Arc::new(ChestBlockEntity::new(chest_pos));
    world.add_block_entity(chest.clone());

    // Persist the initial empty chest so `chunk.is_dirty()` becomes false.
    world.save().await?;
    wait_until(std::time::Duration::from_secs(5), || {
        world
            .level
            .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
            .unwrap_or(false)
    })
    .await?;

    // Modify chest inventory without changing any block state.
    chest.set_stack(0, ItemStack::new(12, &Item::DIAMOND));
    assert!(chest.is_dirty());

    // Drop the ticket and let the chunk scheduler unload the chunk directly.
    set_test_ticket(&world, chunk_pos, false);
    world.level.should_unload.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(std::time::Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&chunk_pos) && !world.block_entities.contains_key(&chunk_pos)
    })
    .await?;
    server.shutdown().await;

    let reopened = crate::entity::ai::test_support::server(&folder).await?;
    let world2 = reopened
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing reopened overworld")?;
    world2.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
    let loaded_chest = world2
        .get_block_entity(&chest_pos)
        .and_then(BlockEntity::get_inventory)
        .ok_or("missing reopened chest block entity")?;
    let stack = loaded_chest.get_stack(0);
    assert_eq!(stack.item.id, Item::DIAMOND.id);
    assert_eq!(stack.item_count, 12);

    reopened.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn dragon_fight_periodic_autosave() -> Result<(), Box<dyn std::error::Error>> {
    use super::dragon_fight::SAVE_FILE;
    use crate::test_support::TestWorld;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::world_info::data_files::{minecraft_data_dir, read_saved_data};

    let world = TestWorld::in_dimension(Dimension::THE_END);
    world
        .dragon_fight
        .as_ref()
        .ok_or("missing fight")?
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .previously_killed = true;
    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .world_age = world.level.autosave_ticks as i64 - 1;
    world.tick_environment();

    let end = &world.level.level_folder.dim_folder;
    let path = minecraft_data_dir(end).join(SAVE_FILE);
    wait_until(std::time::Duration::from_secs(5), || path.exists()).await?;
    let saved = read_saved_data(end, SAVE_FILE)?.ok_or("missing fight save")?;
    assert_eq!(saved.get_bool("previously_killed"), Some(true));
    Ok(())
}

#[tokio::test]
async fn chest_items_persist_on_autosave_when_only_chest_modified()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let chunk_pos = Vector2::new(0, 0);
    let chest_pos = BlockPos::new(1, 64, 1);

    set_test_ticket(&world, chunk_pos, true);
    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

    world.set_block_state(
        &chest_pos,
        Block::CHEST.default_state.id,
        BlockFlags::empty(),
    );
    let chest = Arc::new(ChestBlockEntity::new(chest_pos));
    world.add_block_entity(chest.clone());
    world.save().await?;
    wait_until(std::time::Duration::from_secs(5), || {
        world
            .level
            .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
            .unwrap_or(false)
    })
    .await?;

    chest.set_stack(2, ItemStack::new(7, &Item::EMERALD));
    assert!(chest.is_dirty());

    // Trigger the periodic autosave flag without calling `World::save()`.
    world.level.should_save.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(std::time::Duration::from_secs(5), || {
        !chest.is_dirty()
            && world
                .level
                .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
                .unwrap_or(false)
    })
    .await?;

    // Detach the save hook so shutdown cannot mask a failed autosave.
    world.level.chunk_save_hook.store(Arc::new(None));
    world.block_entities.clear();
    world.ticking_block_entities.clear();
    server.shutdown().await;

    let reopened = crate::entity::ai::test_support::server(&folder).await?;
    let world2 = reopened
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing reopened overworld")?;
    world2.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
    let loaded_chest = world2
        .get_block_entity(&chest_pos)
        .and_then(BlockEntity::get_inventory)
        .ok_or("missing autosaved chest block entity")?;
    let stack = loaded_chest.get_stack(2);
    assert_eq!(stack.item.id, Item::EMERALD.id);
    assert_eq!(stack.item_count, 7);

    reopened.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_disconnect_releases_tickets_and_persists_chest_on_unload()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::chest::ChestBlockEntity;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let (player, _peer) =
        crate::entity::ai::test_support::java_sound_recipient(&server, &world, "chest_tester")?;

    let chunk_pos = Vector2::new(0, 0);
    let chest_pos = BlockPos::new(0, 64, 0);
    super::chunker::update_position(&player);
    wait_until(std::time::Duration::from_secs(5), || {
        world.level.is_chunk_watched(&chunk_pos)
    })
    .await?;
    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

    world.set_block_state(
        &chest_pos,
        Block::CHEST.default_state.id,
        BlockFlags::empty(),
    );
    let chest = Arc::new(ChestBlockEntity::new(chest_pos));
    world.add_block_entity(chest.clone());
    world.save().await?;
    wait_until(std::time::Duration::from_secs(5), || {
        world
            .level
            .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
            .unwrap_or(false)
    })
    .await?;

    chest.set_stack(4, ItemStack::new(5, &Item::NETHERITE_INGOT));

    player.remove().await;
    assert!(!world.level.is_chunk_retained(&chunk_pos));

    world.level.should_unload.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(std::time::Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&chunk_pos) && !world.block_entities.contains_key(&chunk_pos)
    })
    .await?;

    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
    let loaded_chest = world
        .get_block_entity(&chest_pos)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing chest after disconnect unload")?;
    let stack = loaded_chest.get_stack(4);
    assert_eq!(stack.item.id, Item::NETHERITE_INGOT.id);
    assert_eq!(stack.item_count, 5);

    for w in server.worlds.load().iter() {
        w.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn generated_sulfur_rechecks_support_once_on_activation()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{PotentSulfurLikeProperties, PotentSulfurState};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{ProtoChunk, chunk::ChunkData};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let pos = BlockPos::new(8, 64, 8);
    let wet = PotentSulfurLikeProperties {
        potent_sulfur_state: PotentSulfurState::Wet,
    }
    .to_state_id(&Block::POTENT_SULFUR);
    chunk.set_block_absolute_y(8, 63, 8, Block::MAGMA_BLOCK.default_state.id);
    chunk.set_block_absolute_y(8, 64, 8, wet);
    chunk.set_block_absolute_y(8, 65, 8, Block::WATER.default_state.id);
    chunk.custom_data.lock().unwrap().put(
        ProtoChunk::POST_PROCESSING,
        NbtTag::LongArray(vec![pos.as_long()]),
    );
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), chunk.clone());
    let loaded = std::iter::once(pos.chunk_position()).collect();
    world.finish_generated_blocks(&loaded);
    assert_eq!(world.get_block_state_id(&pos), wet);
    for x in -1..=1 {
        for z in -1..=1 {
            if (x, z) != (0, 0) {
                world
                    .level
                    .loaded_chunks
                    .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
            }
        }
    }
    world.finish_generated_blocks(&std::iter::once(Vector2::new(1, 1)).collect());
    let state = PotentSulfurLikeProperties::from_state_id(world.get_block_state_id(&pos));
    assert_eq!(state.potent_sulfur_state, PotentSulfurState::Dormant);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.finish_generated_blocks(&loaded);
    assert_eq!(
        world.get_block_state_id(&pos),
        state.to_state_id(&Block::POTENT_SULFUR)
    );
    world.level.shutdown().await;
    Ok(())
}

fn assert_saved_post_processing_contains(world: &super::World, pending: BlockPos) {
    use pumpkin_world::{ProtoChunk, chunk::ChunkData};

    let owner = pending.chunk_position();
    let saved = world
        .level
        .read_chunk_sync(&owner, |chunk| chunk.internal_to_bytes())
        .unwrap()
        .unwrap();
    let restored = ChunkData::internal_from_bytes(&saved, owner).unwrap();
    assert!(
        restored
            .custom_data
            .lock()
            .unwrap()
            .get_long_array(ProtoChunk::POST_PROCESSING)
            .is_some_and(|positions| positions.contains(&pending.as_long()))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generated_shape_removal_respects_cancellation_and_retries_replacements()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::api::events::{EventPriority, block::block_destroy::BlockDestroyEvent};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{ProtoChunk, chunk::ChunkData, world::BlockFlags};
    use rustc_hash::FxHashSet;

    struct Protect {
        protected: BlockPos,
        pending: BlockPos,
    }
    impl EventRwHandler<BlockDestroyEvent> for Protect {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockDestroyEvent,
        ) -> BoxFuture<'a, ()> {
            if event.block_pos == self.protected {
                // A save during the first callback must retain the unvisited position.
                assert_saved_post_processing_contains(&event.world, self.pending);
                event.cancelled = true;
            } else {
                event.world.set_block_state(
                    &event.block_pos,
                    Block::STONE.default_state.id,
                    BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    for x in -1..=1 {
        for z in -1..=1 {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
        }
    }
    let protected = BlockPos::new(4, 64, 4);
    let replaced = BlockPos::new(8, 64, 8);
    let owner = protected.chunk_position();
    let chunk = world
        .level
        .loaded_chunks
        .get(&owner)
        .ok_or("missing chunk")?
        .clone();
    for pos in [protected, replaced] {
        chunk.set_block_absolute_y(
            pos.0.x as usize,
            64,
            pos.0.z as usize,
            Block::TORCH.default_state.id,
        );
    }
    chunk.custom_data.lock().unwrap().put(
        ProtoChunk::POST_PROCESSING,
        NbtTag::LongArray(vec![protected.as_long(), replaced.as_long()]),
    );
    server.plugin_manager.register_blocking(
        Arc::new(Protect {
            protected,
            pending: replaced,
        }),
        EventPriority::Normal,
        None,
    );
    world.finish_generated_blocks(&FxHashSet::from_iter([owner]));
    assert_eq!(
        world.get_block_state_id(&protected),
        Block::TORCH.default_state.id
    );
    assert_eq!(
        world.get_block_state_id(&replaced),
        Block::STONE.default_state.id
    );
    assert_eq!(
        chunk
            .custom_data
            .lock()
            .unwrap()
            .child_tags
            .get(ProtoChunk::POST_PROCESSING),
        Some(&NbtTag::LongArray(vec![replaced.as_long()]))
    );
    world.finish_generated_blocks(&FxHashSet::default());
    assert!(
        !chunk
            .custom_data
            .lock()
            .unwrap()
            .child_tags
            .contains_key(ProtoChunk::POST_PROCESSING)
    );
    server.shutdown().await;
    Ok(())
}
