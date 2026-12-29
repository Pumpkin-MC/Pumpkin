mod late_peaceful_tests;
mod tnt_bench;

#[tokio::test]
async fn shutdown_reports_save_and_storage_failures_together()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let data = pumpkin_world::world_info::data_files::minecraft_data_dir(
        &world.level.level_folder.dim_folder,
    );
    std::fs::create_dir_all(data.join("raids.dat"))?;

    // A region callback cannot drain its own directory.
    let pos = Vector2::new(0, 0);
    world
        .level
        .insert_loaded_chunk(pos, ChunkData::empty_sync(0, 0));
    world.level.maintain_regions().await?;
    let regions = world.level.regions();
    let route = regions.region_at(pos).ok_or("missing test region")?;
    let session = regions.owner(route)?.begin(route).await?;
    let error = session.context().scope(world.shutdown()).await.unwrap_err();
    drop(session);
    assert!(error.contains("Failed to save raids"), "{error}");
    assert!(error.contains("active operation"), "{error}");
    world.level.try_shutdown().await?;
    Ok(())
}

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

#[derive(Clone, Copy)]
enum ComparatorAction {
    ChangeMode,
    Remove,
    Replace,
    CancelWest,
    Flush,
    PendingOnly,
    Reinstall,
    RemoveAgain,
    Lookup,
    LookupCancelWest,
    Silent,
    SilentCancelWest,
    ConcurrentLookup,
    ConcurrentCancelWest,
}

impl ComparatorAction {
    fn concurrent(self) -> bool {
        matches!(self, Self::ConcurrentLookup | Self::ConcurrentCancelWest)
    }

    fn rebuilds_during_removal(self) -> bool {
        matches!(
            self,
            Self::Reinstall
                | Self::RemoveAgain
                | Self::Lookup
                | Self::LookupCancelWest
                | Self::Silent
                | Self::SilentCancelWest
        )
    }

    fn cancels_west(self) -> bool {
        matches!(
            self,
            Self::ConcurrentCancelWest
                | Self::CancelWest
                | Self::RemoveAgain
                | Self::Flush
                | Self::LookupCancelWest
                | Self::SilentCancelWest
        )
    }
}

// The outgoing entity runs its removal callback after detachment, before physics.
struct RebuildOnRemoval(BlockPos);

impl crate::block::entities::BlockEntity for RebuildOnRemoval {
    fn write_nbt(&self, _: &mut NbtCompound) {}
    fn from_nbt(_: &NbtCompound, pos: BlockPos) -> Self {
        Self(pos)
    }
    fn resource_location(&self) -> &'static str {
        "minecraft:barrel"
    }
    fn get_position(&self) -> BlockPos {
        self.0
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn set_removed(&self, world: &super::World) {
        let runtime = tokio::runtime::Handle::current();
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _guard = runtime.enter();
                    assert!(world.get_live_block_entity(&self.0).is_none());
                    assert!(world.get_block_entity(&self.0).is_some());
                })
                .join()
                .unwrap();
        });
    }
}

fn toggle_missing_barrel(world: &Arc<super::World>, pos: BlockPos) {
    assert!(world.get_live_block_entity(&pos).is_none());
    let mut props = pumpkin_data::block_properties::BarrelLikeProperties::from_state_id(
        world.get_block_state_id(&pos),
    );
    props.open = !props.open;
    world.set_block_state(
        &pos,
        props.to_state_id(&Block::BARREL),
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
}

fn switch_reader_to_subtract(world: &Arc<super::World>, pos: BlockPos) {
    use pumpkin_data::block_properties::{ComparatorLikeProperties, ModeComparator};
    let mut props = ComparatorLikeProperties::from_state_id(world.get_block_state_id(&pos));
    assert!(props.powered);
    assert_eq!(props.mode, ModeComparator::Compare);
    props.mode = ModeComparator::Subtract;
    world.set_block_state(
        &pos,
        props.to_state_id(&Block::COMPARATOR),
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
}

struct ChangeOnComparator(BlockPos, Mutex<Vec<BlockPos>>, ComparatorAction);

impl EventRwHandler<BlockPhysicsEvent> for ChangeOnComparator {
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
                let count = {
                    let mut targets = self.1.lock().unwrap();
                    targets.push(event.block_pos);
                    targets.len()
                };
                let install = || {
                    let tag = block_record("minecraft:barrel", pos);
                    world.add_block_entity(
                        crate::block::entities::block_entity_from_nbt(&tag).unwrap(),
                    );
                };
                if count > 3
                    && matches!(self.2, ComparatorAction::ChangeMode)
                    && event.block_pos == pos.east()
                {
                    switch_reader_to_subtract(world, event.block_pos);
                }
                if self.2.concurrent() {
                    if count > 2
                        && matches!(self.2, ComparatorAction::ConcurrentCancelWest)
                        && event.block_pos == pos.west().west()
                    {
                        event.cancelled = true;
                    }
                    return;
                }
                if count == 3 {
                    // First notification of the second restore, with both readers powered.
                    if matches!(self.2, ComparatorAction::Replace) {
                        install();
                    } else {
                        if matches!(self.2, ComparatorAction::PendingOnly) {
                            // Leave just the serialized record, as before lazy activation.
                            world
                                .block_entities
                                .get_mut(&pos.chunk_position())
                                .unwrap()
                                .remove(&pos)
                                .unwrap();
                            world.untrack_ticking_block_entity(pos.chunk_position(), &pos);
                        }
                        world.remove_block_entity(&pos);
                    }
                } else if count == 4
                    && matches!(
                        self.2,
                        ComparatorAction::Silent | ComparatorAction::SilentCancelWest
                    )
                {
                    toggle_missing_barrel(world, pos);
                } else if count == 4
                    && matches!(
                        self.2,
                        ComparatorAction::Lookup | ComparatorAction::LookupCancelWest
                    )
                {
                    assert!(world.get_live_block_entity(&pos).is_none());
                    assert!(world.get_block_entity(&pos).is_some());
                } else if count == 4 && matches!(self.2, ComparatorAction::Replace) {
                    let owner = world.get_live_block_entity(&pos).unwrap();
                    assert!(!owner.is_comparator_dirty());
                    world.add_block_entity(owner);
                } else if count == 4
                    && matches!(
                        self.2,
                        ComparatorAction::Reinstall | ComparatorAction::RemoveAgain
                    )
                {
                    assert!(world.get_live_block_entity(&pos).is_none());
                    install();
                    if matches!(self.2, ComparatorAction::RemoveAgain) {
                        world.remove_block_entity(&pos);
                    }
                } else if ((count > 3
                    && matches!(
                        self.2,
                        ComparatorAction::CancelWest
                            | ComparatorAction::Flush
                            | ComparatorAction::LookupCancelWest
                            | ComparatorAction::SilentCancelWest
                    ))
                    || (matches!(count, 5 | 6) && matches!(self.2, ComparatorAction::RemoveAgain)))
                    && event.block_pos == pos.west().west()
                {
                    event.cancelled = true;
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_removal_uses_updated_comparator_mode() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::ChangeMode).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_stops_comparator_updates_after_removal() -> Result<(), Box<dyn std::error::Error>>
{
    check_comparator_change(ComparatorAction::Remove).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_refreshes_clean_replacement() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::Replace).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_allows_cancelling_one_removal_reader() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::CancelWest).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_removal_notifies_for_pending_only_input() -> Result<(), Box<dyn std::error::Error>>
{
    check_comparator_change(ComparatorAction::PendingOnly).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_rechecks_removal_after_reinstallation() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::Reinstall).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_discards_first_removal_after_a_second_removal()
-> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::RemoveAgain).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_cancellation_survives_dirty_flush() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::Flush).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_barrel_lookup_refreshes_both_readers() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::Lookup).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_barrel_lookup_respects_cancellation() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::LookupCancelWest).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_concurrent_barrel_lookup() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::ConcurrentLookup).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_concurrent_barrel_lookup_cancelled() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::ConcurrentCancelWest).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_silent_barrel_change_during_removal() -> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::Silent).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_saved_barrel_on_output_update() -> Result<(), Box<dyn std::error::Error>> {
    check_saved_barrel_readers(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_saved_barrel_respects_cancelled_reader() -> Result<(), Box<dyn std::error::Error>>
{
    check_saved_barrel_readers(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_vacant_barrel_neighbor_lookup_respects_cancellation()
-> Result<(), Box<dyn std::error::Error>> {
    check_vacant_barrel_lookup(false, true, None).await?;
    check_vacant_barrel_lookup(false, false, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_vacant_barrel_output_lookup_respects_cancellation()
-> Result<(), Box<dyn std::error::Error>> {
    check_vacant_barrel_lookup(true, true, None).await?;
    check_vacant_barrel_lookup(true, false, None).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RebuildPoint {
    Registration,
    Validation,
}

thread_local! {
    static REBUILD_POINT: std::cell::Cell<Option<RebuildPoint>> = const { std::cell::Cell::new(None) };
}

pub(super) fn rebuild_at(world: &Arc<super::World>, input: BlockPos, point: RebuildPoint) {
    if REBUILD_POINT.get() == Some(point) {
        REBUILD_POINT.set(None);
        // Complete the competing lookup between the two observations without sleeps.
        std::thread::scope(|scope| {
            scope
                .spawn(|| assert!(world.get_block_entity(&input).is_some()))
                .join()
                .unwrap();
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_vacant_barrel_concurrent_neighbor_lookup() -> Result<(), Box<dyn std::error::Error>>
{
    check_vacant_barrel_lookup(false, false, Some(RebuildPoint::Registration)).await?;
    check_vacant_barrel_lookup(false, true, Some(RebuildPoint::Registration)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_vacant_barrel_concurrent_output_lookup() -> Result<(), Box<dyn std::error::Error>>
{
    check_vacant_barrel_lookup(true, false, Some(RebuildPoint::Registration)).await?;
    check_vacant_barrel_lookup(true, true, Some(RebuildPoint::Registration)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_vacant_barrel_concurrent_validation() -> Result<(), Box<dyn std::error::Error>> {
    check_vacant_barrel_lookup(true, false, Some(RebuildPoint::Validation)).await?;
    check_vacant_barrel_lookup(true, true, Some(RebuildPoint::Validation)).await
}

async fn check_vacant_barrel_lookup(
    output_update: bool,
    cancel: bool,
    concurrent: Option<RebuildPoint>,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Lookup(BlockPos, AtomicUsize, bool);
    impl EventRwHandler<BlockPhysicsEvent> for Lookup {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if event.block_pos == self.0.west() && self.1.fetch_add(1, Ordering::Relaxed) == 0 {
                assert!(event.world.get_block_entity(&self.0).is_some());
                event.cancelled = self.2;
            }
            Box::pin(std::future::ready(()))
        }
    }
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_ticking_test_chunk(&world, pos).await;
    world.set_block_state(&pos, Block::BARREL.default_state.id, BlockFlags::NOTIFY_ALL);
    let reader = pos.west();
    add_comparator_reader(&world, reader, HorizontalFacing::East);
    world.remove_block_entity(&pos);
    assert!(world.comparator_updates.is_empty());
    assert!(world.get_existing_block_entity(&pos).is_none());
    assert!(pending_record(&chunk, pos).is_none());
    world.set_block_state(
        &reader.down(),
        Block::AIR.default_state.id,
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    assert_eq!(world.get_block(&reader), &Block::COMPARATOR);
    let handler = Arc::new(Lookup(pos, AtomicUsize::new(0), cancel));
    server.plugin_manager.register_blocking(
        handler.clone(),
        crate::plugin::EventPriority::Normal,
        None,
    );
    REBUILD_POINT.set(concurrent);
    if output_update {
        world.update_neighbour_for_output_signal(&pos, &Block::BARREL);
    } else {
        world.update_neighbor(&reader, &Block::BARREL);
    }
    assert!(REBUILD_POINT.take().is_none());
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    assert!(world.get_live_block_entity(&pos).is_some());
    assert_eq!(
        world.get_block(&reader),
        if cancel {
            &Block::COMPARATOR
        } else {
            &Block::AIR
        }
    );
    assert!(comparator_batch(&world, &chunk).is_empty());
    assert!(world.comparator_updates.is_empty());
    server.shutdown().await;
    Ok(())
}

fn save_pending_inventory(
    world: &Arc<super::World>,
    chunk: &ChunkData,
    pos: BlockPos,
) -> NbtCompound {
    let entity = world.get_live_block_entity(&pos).unwrap();
    entity
        .clone()
        .get_inventory()
        .unwrap()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    world.sync_block_entity(&entity);
    let saved = pending_record(chunk, pos).unwrap();
    world
        .block_entities
        .get_mut(&pos.chunk_position())
        .unwrap()
        .remove(&pos)
        .unwrap();
    world.untrack_ticking_block_entity(pos.chunk_position(), &pos);
    assert!(world.get_live_block_entity(&pos).is_none());
    saved
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_saved_side_readers() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, _) = loot_readers(&world, pos, LootCase::SideSingle).await?;
    add_comparator_reader(&world, pos.north(), HorizontalFacing::South);
    let saved = save_pending_inventory(&world, &chunk, pos);
    let side = pos.west().north();
    let barrel = world.get_live_block_entity(&side).unwrap();
    let tag = block_record("minecraft:barrel", side);
    let new = crate::block::entities::block_entity_from_nbt(&tag).unwrap();
    assert!(world.restore_block_entity(Some(&barrel), &new, &tag));
    let due = comparator_batch(&world, &chunk);
    assert_eq!(due.len(), 2);
    for reader in [pos.west(), pos.north()] {
        assert!(due.contains(&reader));
        assert!(tick_comparator(&world, &reader));
    }
    assert_eq!(pending_record(&chunk, pos), Some(saved));
    assert!(world.comparator_updates.is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_saved_lookup_during_physics() -> Result<(), Box<dyn std::error::Error>> {
    struct Lookup(BlockPos);
    impl EventRwHandler<BlockPhysicsEvent> for Lookup {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            assert!(event.world.get_existing_block_entity(&self.0).is_some());
            Box::pin(std::future::ready(()))
        }
    }
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, _) = loot_readers(&world, pos, LootCase::SideSingle).await?;
    let saved = save_pending_inventory(&world, &chunk, pos);
    server.plugin_manager.register_blocking(
        Arc::new(Lookup(pos)),
        crate::plugin::EventPriority::Normal,
        None,
    );
    world.update_neighbor(&pos.west(), &Block::BARREL);
    assert_eq!(comparator_batch(&world, &chunk), [pos.west()]);
    assert!(tick_comparator(&world, &pos.west()));
    assert_eq!(pending_record(&chunk, pos), Some(saved));
    assert!(world.comparator_updates.is_empty());
    server.shutdown().await;
    Ok(())
}

async fn check_saved_barrel_readers(cancel_west: bool) -> Result<(), Box<dyn std::error::Error>> {
    struct CancelReader(BlockPos);

    impl EventRwHandler<BlockPhysicsEvent> for CancelReader {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if event.block_pos == self.0 {
                event.cancelled = true;
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_ticking_test_chunk(&world, pos).await;
    let flags = BlockFlags::NOTIFY_ALL;
    world.set_block_state(&pos, Block::BARREL.default_state.id, flags);
    for side in [pos.east(), pos.west()] {
        world.set_block_state(&side, Block::STONE.default_state.id, flags);
    }
    let east = pos.east().east();
    let west = pos.west().west();
    add_comparator_reader(&world, east, HorizontalFacing::West);
    add_comparator_reader(&world, west, HorizontalFacing::East);
    let saved = save_pending_inventory(&world, &chunk, pos);
    if cancel_west {
        server.plugin_manager.register_blocking(
            Arc::new(CancelReader(west)),
            crate::plugin::EventPriority::Normal,
            None,
        );
    }
    assert!(world.get_live_block_entity(&pos).is_none());
    world.update_neighbour_for_output_signal(&pos, &Block::BARREL);
    let due = comparator_batch(&world, &chunk);
    assert_eq!(due.len(), if cancel_west { 1 } else { 2 });
    assert!(due.contains(&east));
    assert_eq!(due.contains(&west), !cancel_west);
    for side in due {
        assert!(tick_comparator(&world, &side));
    }
    assert_eq!(pending_record(&chunk, pos), Some(saved));
    assert!(world.comparator_updates.is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_silent_barrel_change_respects_cancellation()
-> Result<(), Box<dyn std::error::Error>> {
    check_comparator_change(ComparatorAction::SilentCancelWest).await
}

fn apply_barrel_change(
    world: &Arc<super::World>,
    chunk: &ChunkData,
    pos: BlockPos,
    action: ComparatorAction,
) -> bool {
    let concurrent = action.concurrent();
    if concurrent {
        world
            .block_entities
            .get_mut(&pos.chunk_position())
            .unwrap()
            .insert(pos, Arc::new(RebuildOnRemoval(pos)));
        world.remove_block_entity(&pos);
        assert!(world.comparator_updates.is_empty());
        assert_eq!(pending_record(chunk, pos), world.get_block_entity_nbt(&pos));
        assert!(
            world
                .get_live_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
                .get_stack(0)
                .is_empty()
        );
    } else if matches!(action, ComparatorAction::Flush) {
        let barrel = world.get_live_block_entity(&pos).unwrap();
        assert!(barrel.is_comparator_dirty());
        world.flush_block_entities(vec![barrel]);
    } else {
        world.update_neighbor(&pos.north(), &Block::BARREL);
    }
    concurrent
}

async fn check_comparator_change(
    action: ComparatorAction,
) -> Result<(), Box<dyn std::error::Error>> {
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
    add_comparator_reader(&world, pos.east(), HorizontalFacing::West);
    add_comparator_reader(&world, downstream, HorizontalFacing::West);
    add_comparator_reader(&world, pos.west().west(), HorizontalFacing::East);
    let handler = Arc::new(ChangeOnComparator(pos, Mutex::default(), action));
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
    let concurrent = apply_barrel_change(&world, &chunk, pos, action);
    let replaced = concurrent
        || matches!(action, ComparatorAction::Replace)
        || action.rebuilds_during_removal() && !matches!(action, ComparatorAction::RemoveAgain);
    let cancelled = action.cancels_west();
    if matches!(action, ComparatorAction::ChangeMode) {
        assert_eq!(
            ComparatorLikeProperties::from_state_id(world.get_block_state_id(&pos.east())).mode,
            pumpkin_data::block_properties::ModeComparator::Subtract
        );
    }
    let due = advance();
    assert_eq!(due.len(), if cancelled { 1 } else { 2 });
    for side in &sides {
        if cancelled && *side == pos.west().west() {
            assert!(
                ComparatorLikeProperties::from_state_id(world.get_block_state_id(side)).powered
            );
        } else {
            assert!(due.contains(side));
            assert!(!tick_comparator(&world, side));
        }
    }
    assert_eq!(advance(), [downstream]);
    assert!(!tick_comparator(&world, &downstream));
    assert_eq!(world.get_live_block_entity(&pos).is_some(), replaced);
    assert_eq!(pending_record(&chunk, pos).is_some(), replaced);
    let events = handler.1.lock().unwrap().clone();
    assert_eq!(
        events.len(),
        if concurrent {
            4
        } else if action.rebuilds_during_removal() {
            6
        } else {
            5
        }
    );
    for side in sides {
        assert!(events[events.len() - 2..].contains(&side));
    }
    server.shutdown().await;
    Ok(())
}

async fn powered_chest_readers(
    world: &Arc<super::World>,
    pos: BlockPos,
) -> Result<(Arc<ChunkData>, [BlockPos; 2]), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    use crate::block::entities::BlockEntity;
    let chunk = load_ticking_test_chunk(world, pos).await;
    let chest = pair_reloaded_chest(world, pos)?;
    let readers = [pos.west(), pos.east().east()];
    add_comparator_reader(world, readers[0], HorizontalFacing::East);
    add_comparator_reader(world, readers[1], HorizontalFacing::West);
    let inventory = chest.get_inventory().unwrap();
    for slot in 0..inventory.size() {
        inventory.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
    }
    for reader in readers {
        assert!(tick_comparator(world, &reader));
        assert_eq!(ComparatorBlock.get_output_level(world, reader), 8);
    }
    Ok((chunk, readers))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_uses_mode_changed_during_loot() -> Result<(), Box<dyn std::error::Error>> {
    check_reader_change_during_loot(switch_reader_to_subtract).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_clears_output_when_unpowered_during_loot()
-> Result<(), Box<dyn std::error::Error>> {
    check_reader_change_during_loot(|world, pos| {
        use pumpkin_data::block_properties::ComparatorLikeProperties;
        let mut props = ComparatorLikeProperties::from_state_id(world.get_block_state_id(&pos));
        assert!(props.powered);
        props.powered = false;
        world.set_block_state(
            &pos,
            props.to_state_id(&Block::COMPARATOR),
            BlockFlags::UPDATE_KNOWN_SHAPE,
        );
    })
    .await
}

async fn check_reader_change_during_loot(
    change: fn(&Arc<super::World>, BlockPos),
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    use crate::plugin::{EventPriority, api::events::world::loot_generate::LootGenerateEvent};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ChangeReader(BlockPos, AtomicUsize, fn(&Arc<super::World>, BlockPos));

    impl EventRwHandler<LootGenerateEvent> for ChangeReader {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert_eq!(self.1.fetch_add(1, Ordering::Relaxed), 0);
                event.cancelled = true;
                let world =
                    server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                (self.2)(&world, self.0);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, readers) = powered_chest_readers(&world, pos).await?;
    let handler = Arc::new(ChangeReader(readers[0], AtomicUsize::new(0), change));
    server
        .plugin_manager
        .register_blocking(handler.clone(), EventPriority::Normal, None);
    let packed = trigger_loot_read(&world, pos, LootCase::PoweredPair);
    world.flush_block_entities(vec![packed]);
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    let due = comparator_batch(&world, &chunk);
    assert_eq!(due.len(), 2);
    for reader in readers {
        assert!(due.contains(&reader));
        assert!(!tick_comparator(&world, &reader));
        assert_eq!(ComparatorBlock.get_output_level(&world, reader), 0);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_readers_follow_replacement_and_removal()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    use crate::block::entities::BlockEntity;
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, readers) = powered_chest_readers(&world, pos).await?;
    let old = world.get_live_block_entity(&pos.east()).unwrap();
    let new = Arc::new(crate::block::entities::chest::ChestBlockEntity::new(
        pos.east(),
    ));
    let inventory = new.clone().get_inventory().unwrap();
    for slot in 0..4 {
        inventory.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
    }
    assert!(world.replace_block_entity(&old, new));
    let due = comparator_batch(&world, &chunk);
    for reader in readers {
        assert!(due.contains(&reader));
        tick_comparator(&world, &reader);
        assert_eq!(ComparatorBlock.get_output_level(&world, reader), 9);
    }
    world.remove_block_entity(&pos.east());
    let due = comparator_batch(&world, &chunk);
    assert!(readers.iter().all(|reader| due.contains(reader)));
    assert!(tick_comparator(&world, &readers[0]));
    assert!(!tick_comparator(&world, &readers[1]));
    assert_eq!(ComparatorBlock.get_output_level(&world, readers[0]), 15);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_populated_chest_does_not_repeat_cancelled_update_on_flush()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CancelFirst(BlockPos, AtomicUsize);

    impl EventRwHandler<BlockPhysicsEvent> for CancelFirst {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if event.block_pos == self.0 {
                event.cancelled = self.1.fetch_add(1, Ordering::Relaxed) == 0;
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, [west, east]) = powered_chest_readers(&world, pos).await?;
    let handler = Arc::new(CancelFirst(east, AtomicUsize::new(0)));
    server.plugin_manager.register_blocking(
        handler.clone(),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let old = world.get_live_block_entity(&pos.east()).unwrap();
    let new = Arc::new(ChestBlockEntity::new(pos.east()));
    let inventory = new.clone().get_inventory().unwrap();
    for slot in 0..4 {
        inventory.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
    }
    assert!(new.is_comparator_dirty());
    assert!(world.replace_block_entity(&old, new.clone()));
    assert!(new.is_dirty());
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    world.flush_block_entities(vec![new.clone()]);
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    assert_eq!(comparator_batch(&world, &chunk), [west]);
    assert!(tick_comparator(&world, &west));
    assert_eq!(ComparatorBlock.get_output_level(&world, west), 9);
    assert_eq!(ComparatorBlock.get_output_level(&world, east), 8);

    // A saved mismatch alone does not authorize a retry of the vetoed update.
    world.sync_block_entities_to_chunk(&chunk, true);
    world.migrate_pending_block_entities(pos.chunk_position());
    assert!(comparator_batch(&world, &chunk).is_empty());
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    assert_eq!(ComparatorBlock.get_output_level(&world, east), 8);
    let new = world.get_live_block_entity(&pos.east()).unwrap();
    let inventory = new.clone().get_inventory().unwrap();
    inventory.set_stack(4, ItemStack::new(64, &Item::DIAMOND));
    world.flush_block_entities(vec![new]);
    assert_eq!(handler.1.load(Ordering::Relaxed), 2);
    assert_eq!(comparator_batch(&world, &chunk), [east]);
    assert!(tick_comparator(&world, &east));
    assert_eq!(ComparatorBlock.get_output_level(&world, east), 9);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn component_only_barrel_persists_and_notifies_each_reader_once()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::data_component_impl::{BlockEntityDataImpl, ContainerImpl};
    use pumpkin_util::{GameMode, Hand, PermissionLvl};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CancelEast(BlockPos, AtomicUsize);

    impl EventRwHandler<BlockPhysicsEvent> for CancelEast {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if event.block_pos == self.0.east()
                && event
                    .world
                    .get_live_block_entity(&self.0)
                    .and_then(crate::block::entities::BlockEntity::get_inventory)
                    .is_some_and(|inventory| inventory.get_stack(0).item_count == 32)
            {
                event.cancelled = self.1.fetch_add(1, Ordering::Relaxed) == 0;
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_ticking_test_chunk(&world, pos).await;
    world.set_block_state(
        &pos.south(),
        Block::STONE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    add_comparator_reader(&world, pos.east(), HorizontalFacing::West);
    add_comparator_reader(&world, pos.west(), HorizontalFacing::East);
    let player = server
        .spawn_simulated_player(
            &world,
            "BarrelPlacer",
            pos.north().north().to_f64(),
            GameMode::Survival,
        )
        .await?;
    player.set_permission_level(PermissionLvl::Four)?;
    let handler = Arc::new(CancelEast(pos, AtomicUsize::new(0)));
    server.plugin_manager.register_blocking(
        handler.clone(),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let mut item = ItemStack::new(1, &Item::BARREL);
    item.set_data_component(ContainerImpl {
        items: vec![(0, ItemStack::new(32, &Item::DIAMOND))],
    });
    assert!(item.get_data_component::<BlockEntityDataImpl>().is_none());
    player
        .player()
        .inventory()
        .set_stack_in_hand(Hand::Right, item);
    player.use_block_face(
        &pos.south(),
        pumpkin_data::BlockDirection::North,
        Hand::Right,
    )?;
    let barrel = world.get_live_block_entity(&pos).ok_or("missing barrel")?;
    assert_eq!(
        barrel
            .clone()
            .get_inventory()
            .unwrap()
            .get_stack(0)
            .item_count,
        32
    );
    let mut saved = [ItemStack::EMPTY.clone()];
    pumpkin_inventory::sync_read_items_from_nbt(&pending_record(&chunk, pos).unwrap(), &mut saved);
    assert_eq!(
        (saved[0].get_item(), saved[0].item_count),
        (&Item::DIAMOND, 32)
    );
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    world.flush_block_entities(vec![barrel]);
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    assert_eq!(comparator_batch(&world, &chunk), [pos.west()]);
    assert!(tick_comparator(&world, &pos.west()));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_rechecks_owner_after_loot_callback() -> Result<(), Box<dyn std::error::Error>>
{
    check_loot_replacement(LootCase::PoweredPair).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_keeps_cancelled_replacement_packed() -> Result<(), Box<dyn std::error::Error>>
{
    check_loot_replacement(LootCase::PackedSingle).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_strict_template_stops_stale_readers()
-> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::TemplateSingle).await?;
    check_loot_replacement(LootCase::TemplatePair).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_keeps_second_half_packed_after_replacement()
-> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::PackedPair).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_side_trigger_keeps_replacement_packed()
-> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::SideSingle).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_side_trigger_keeps_other_half_packed()
-> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::SidePair).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_neighbor_keeps_cancelled_loot() -> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::NeighborSingle).await?;
    check_loot_replacement(LootCase::NeighborPair).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_concurrent_replacement_keeps_cancelled_loot()
-> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::ConcurrentSingle).await?;
    check_loot_replacement(LootCase::ConcurrentPair).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_concurrent_fill_keeps_vacant_half_packed()
-> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::FillVacancy).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_reinstalled_half_invalidates_concurrent_read()
-> Result<(), Box<dyn std::error::Error>> {
    check_loot_replacement(LootCase::ReinstallHalf).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_stops_reading_when_comparator_is_removed()
-> Result<(), Box<dyn std::error::Error>> {
    check_disconnected_chest(ChestInterruption::RemoveReader).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_stops_reading_through_removed_stone()
-> Result<(), Box<dyn std::error::Error>> {
    check_disconnected_chest(ChestInterruption::RemoveStone).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_stops_reading_when_first_half_is_blocked()
-> Result<(), Box<dyn std::error::Error>> {
    check_disconnected_chest(ChestInterruption::BlockFirst).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_stops_reading_when_second_half_is_blocked()
-> Result<(), Box<dyn std::error::Error>> {
    check_disconnected_chest(ChestInterruption::BlockSecond).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_scheduled_tick_preserves_reader_removal()
-> Result<(), Box<dyn std::error::Error>> {
    check_disconnected_chest(ChestInterruption::RemoveDuringTick).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_strict_template_preserves_reader_removal()
-> Result<(), Box<dyn std::error::Error>> {
    check_disconnected_chest(ChestInterruption::RemoveDuringTemplate).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_player_placement_preserves_reader_removal()
-> Result<(), Box<dyn std::error::Error>> {
    check_disconnected_chest(ChestInterruption::RemoveDuringPlacement).await
}

async fn player_place_reader(
    server: &Arc<Server>,
    world: &Arc<super::World>,
    reader: BlockPos,
) -> Result<(), Box<dyn std::error::Error>> {
    let player = server
        .spawn_simulated_player(
            world,
            "GatePlacer",
            reader.north().north().to_f64(),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    world.block_registry.player_placed(
        world,
        &Block::COMPARATOR,
        world.get_block_state_id(&reader),
        &reader,
        pumpkin_data::BlockDirection::Up,
        player.player(),
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_player_placement_schedules_powered_reader_in_one_tick()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_ticking_test_chunk(&world, pos).await;
    world.set_block_state(&pos, Block::CHEST.default_state.id, BlockFlags::NOTIFY_ALL);
    let reader = pos.west();
    add_comparator_reader(&world, reader, HorizontalFacing::East);
    world
        .get_live_block_entity(&pos)
        .unwrap()
        .get_inventory()
        .unwrap()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    player_place_reader(&server, &world, reader).await?;
    let active = std::iter::once(Vector2::new(chunk.x, chunk.z)).collect();
    let mut ticks = pumpkin_world::level::TickData::default();
    world.level.get_tick_data(&mut ticks, &active, 0);
    assert_eq!(ticks.block_ticks.len(), 1);
    assert_eq!(ticks.block_ticks[0].position, reader);
    assert!(tick_comparator(&world, &reader));
    server.shutdown().await;
    Ok(())
}

enum ChestInterruption {
    RemoveDuringTemplate,
    RemoveDuringPlacement,
    RemoveDuringTick,
    RemoveReader,
    RemoveStone,
    BlockFirst,
    BlockSecond,
}

async fn check_disconnected_chest(
    action: ChestInterruption,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::{EventPriority, api::events::world::loot_generate::LootGenerateEvent};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DisconnectInput(BlockPos, AtomicUsize, pumpkin_data::BlockStateId);

    impl EventRwHandler<LootGenerateEvent> for DisconnectInput {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.1.fetch_add(1, Ordering::Relaxed) == 0 {
                    event.cancelled = true;
                    let world = server
                        .get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                    world.set_block_state(&self.0, self.2, BlockFlags::UPDATE_KNOWN_SHAPE);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_ticking_test_chunk(&world, pos).await;
    pair_reloaded_chest(&world, pos)?;
    let reader = if matches!(action, ChestInterruption::RemoveStone) {
        world.set_block_state(
            &pos.west(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        pos.west().west()
    } else {
        pos.west()
    };
    add_comparator_reader(&world, reader, HorizontalFacing::East);
    pack_chest_for_read(&world, pos.east());
    pack_chest_for_read(&world, pos);
    let (changed, state) = match action {
        ChestInterruption::RemoveDuringTemplate
        | ChestInterruption::RemoveDuringPlacement
        | ChestInterruption::RemoveDuringTick
        | ChestInterruption::RemoveReader
        | ChestInterruption::RemoveStone => (pos.west(), Block::AIR.default_state.id),
        ChestInterruption::BlockFirst => (pos.up(), Block::STONE.default_state.id),
        ChestInterruption::BlockSecond => (pos.east().up(), Block::STONE.default_state.id),
    };
    let handler = Arc::new(DisconnectInput(changed, AtomicUsize::new(0), state));
    server
        .plugin_manager
        .register_blocking(handler.clone(), EventPriority::Normal, None);
    if matches!(action, ChestInterruption::RemoveDuringTemplate) {
        use pumpkin_world::generation::structure::template::BlockPlacer;

        let mut placer = super::block_placer::WorldBlockPlacer::new(&world);
        let mut tag = block_record("minecraft:chest", pos);
        tag.put_string("LootTable", "minecraft:blocks/dirt".into());
        placer.set_block_with_nbt(&pos.0, world.get_block_state(&pos), tag);
        placer.finalize();
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    } else if matches!(action, ChestInterruption::RemoveDuringPlacement) {
        player_place_reader(&server, &world, reader).await?;
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    } else if matches!(action, ChestInterruption::RemoveDuringTick) {
        tick_comparator(&world, &reader);
    } else {
        world.update_neighbor(&reader, &Block::BARREL);
    }
    let first = world.get_live_block_entity(&pos).unwrap();
    let second = world.get_live_block_entity(&pos.east()).unwrap();
    world.flush_block_entities(vec![first, second.clone()]);
    assert_eq!(world.get_block_state_id(&changed), state);
    assert_eq!(handler.1.load(Ordering::Relaxed), 1);
    assert!(second.has_loot_table());
    assert!(
        pending_record(&chunk, pos.east())
            .unwrap()
            .get_string("LootTable")
            .is_some()
    );
    assert!(comparator_batch(&world, &chunk).is_empty());
    assert!(world.comparator_updates.is_empty());
    server.shutdown().await;
    Ok(())
}

#[derive(Clone, Copy)]
enum LootCase {
    TemplateSingle,
    TemplatePair,
    PoweredPair,
    PackedSingle,
    PackedPair,
    SideSingle,
    SidePair,
    NeighborSingle,
    NeighborPair,
    ConcurrentSingle,
    ConcurrentPair,
    FillVacancy,
    ReinstallHalf,
}

impl LootCase {
    fn changes_other_half(self) -> bool {
        matches!(self, Self::FillVacancy | Self::ReinstallHalf)
    }

    fn replacement(self, pos: BlockPos) -> Arc<dyn crate::block::entities::BlockEntity> {
        use crate::block::entities::chest::ChestBlockEntity;
        if matches!(self, Self::PoweredPair) {
            Arc::new(ChestBlockEntity::new(pos))
        } else {
            packed_chest(if self.changes_other_half() {
                pos.east()
            } else {
                pos
            })
        }
    }

    fn template(self) -> bool {
        matches!(self, Self::TemplateSingle | Self::TemplatePair)
    }

    fn expected_events(self) -> usize {
        if matches!(self, Self::ReinstallHalf) {
            3
        } else {
            2
        }
    }

    fn packed_pair(self) -> bool {
        matches!(
            self,
            Self::PackedPair
                | Self::TemplatePair
                | Self::SidePair
                | Self::NeighborPair
                | Self::ConcurrentPair
                | Self::FillVacancy
                | Self::ReinstallHalf
        )
    }

    fn side_trigger(self) -> bool {
        matches!(
            self,
            Self::SideSingle | Self::SidePair | Self::ConcurrentSingle | Self::ConcurrentPair
        )
    }
}

fn trigger_loot_read(
    world: &Arc<super::World>,
    pos: BlockPos,
    case: LootCase,
) -> Arc<dyn crate::block::entities::BlockEntity> {
    let old = world.get_live_block_entity(&pos).unwrap();
    let mut tag = block_record("minecraft:chest", pos);
    tag.put_string("LootTable", "minecraft:blocks/dirt".into());
    if case.template() {
        use pumpkin_world::generation::structure::template::BlockPlacer;
        let mut placer = super::block_placer::WorldBlockPlacer::new(world);
        placer.set_block_with_nbt(&pos.0, world.get_block_state(&pos), tag);
        let side = pos.west().north();
        placer.set_block_with_nbt(
            &side.0,
            Block::BARREL.default_state,
            block_record("minecraft:barrel", side),
        );
        let packed = world.get_live_block_entity(&pos).unwrap();
        placer.finalize();
        return packed;
    }
    let packed = crate::block::entities::block_entity_from_nbt(&tag).unwrap();
    if matches!(
        case,
        LootCase::NeighborSingle
            | LootCase::NeighborPair
            | LootCase::FillVacancy
            | LootCase::ReinstallHalf
    ) {
        assert!(world.replace_block_entity_before_updates(&old, packed.clone()));
        world.update_neighbor(&pos.west(), &Block::BARREL);
    } else if case.side_trigger() {
        assert!(world.replace_block_entity_before_updates(&old, packed.clone()));
        let side = pos.west().north();
        let barrel = world.get_live_block_entity(&side).unwrap();
        let nbt = block_record("minecraft:barrel", side);
        let new = crate::block::entities::block_entity_from_nbt(&nbt).unwrap();
        assert!(world.restore_block_entity(Some(&barrel), &new, &nbt));
    } else {
        assert!(world.restore_block_entity(Some(&old), &packed, &tag));
    }
    packed
}

fn packed_chest(pos: BlockPos) -> Arc<dyn crate::block::entities::BlockEntity> {
    let mut tag = block_record("minecraft:chest", pos);
    tag.put_string("LootTable", "minecraft:blocks/dirt".into());
    crate::block::entities::block_entity_from_nbt(&tag).unwrap()
}

fn pack_chest_for_read(world: &Arc<super::World>, pos: BlockPos) {
    let old = world.get_live_block_entity(&pos).unwrap();
    assert!(world.replace_block_entity_before_updates(&old, packed_chest(pos)));
}

async fn loot_readers(
    world: &Arc<super::World>,
    pos: BlockPos,
    case: LootCase,
) -> Result<(Arc<ChunkData>, Option<[BlockPos; 2]>), Box<dyn std::error::Error>> {
    if matches!(case, LootCase::PoweredPair) {
        let (chunk, readers) = powered_chest_readers(world, pos).await?;
        return Ok((chunk, Some(readers)));
    }
    let chunk = load_ticking_test_chunk(world, pos).await;
    if case.packed_pair() {
        pair_reloaded_chest(world, pos)?;
    } else {
        world.set_block_state(&pos, Block::CHEST.default_state.id, BlockFlags::NOTIFY_ALL);
    }
    if case.side_trigger() {
        world.set_block_state(
            &pos.west().north(),
            Block::BARREL.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
    }
    add_comparator_reader(world, pos.west(), HorizontalFacing::East);
    if case.template() {
        let east = if case.packed_pair() {
            pos.east().east()
        } else {
            pos.east()
        };
        add_comparator_reader(world, east, HorizontalFacing::West);
    }
    if matches!(case, LootCase::FillVacancy) {
        world.remove_block_entity(&pos.east());
        assert!(world.get_existing_block_entity(&pos.east()).is_none());
    } else if case.packed_pair() {
        pack_chest_for_read(world, pos.east());
    }
    Ok((chunk, None))
}

fn flush_loot_replacement(
    world: &Arc<super::World>,
    pos: BlockPos,
    packed: Arc<dyn crate::block::entities::BlockEntity>,
    case: LootCase,
) {
    let mut entities = vec![packed];
    if case.changes_other_half() {
        assert!(!world.is_block_tick_scheduled(&pos.west(), &Block::COMPARATOR));
    } else {
        entities.push(world.get_live_block_entity(&pos).unwrap());
    }
    if case.packed_pair() {
        entities.push(world.get_live_block_entity(&pos.east()).unwrap());
    }
    world.flush_block_entities(entities);
    if case.packed_pair() {
        assert!(
            world
                .get_live_block_entity(&pos.east())
                .unwrap()
                .has_loot_table()
        );
    }
}

fn replace_other_half(
    world: &super::World,
    replacement: &Arc<dyn crate::block::entities::BlockEntity>,
) {
    if let Some(original) = world.get_live_block_entity(&replacement.get_position()) {
        assert!(original.has_loot_table());
        assert!(world.replace_block_entity(&original, replacement.clone()));
        assert!(world.replace_block_entity(replacement, original));
    } else {
        world.add_block_entity(replacement.clone());
    }
}

fn replace_during_loot(concurrent: bool, replace: impl FnOnce() + Send) {
    if concurrent {
        let runtime = tokio::runtime::Handle::current();
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let _guard = runtime.enter();
                    replace();
                })
                .join()
                .unwrap();
        });
    } else {
        replace();
    }
}

fn verify_loot_flush(world: &Arc<super::World>, chunk: &ChunkData, pos: BlockPos, case: LootCase) {
    let packed = trigger_loot_read(world, pos, case);
    let changed_other_half = case.changes_other_half();
    assert_eq!(
        world.is_registered_block_entity(&packed),
        changed_other_half
    );
    flush_loot_replacement(world, pos, packed, case);
    if case.template() {
        assert!(
            pending_record(chunk, pos)
                .unwrap()
                .get_string("LootTable")
                .is_some()
        );
    }
    if changed_other_half {
        assert!(
            pending_record(chunk, pos)
                .unwrap()
                .get_string("LootTable")
                .is_none()
        );
        assert!(
            pending_record(chunk, pos.east())
                .unwrap()
                .get_string("LootTable")
                .is_some()
        );
    }
}

#[derive(Clone, Copy)]
enum SideReplacement {
    BarrelPhysics,
    NeighborPhysics,
    SiblingLoot,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_side_physics_preserves_cancelled_loot()
-> Result<(), Box<dyn std::error::Error>> {
    check_side_replacement(SideReplacement::BarrelPhysics).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_neighbor_physics_preserves_cancelled_loot()
-> Result<(), Box<dyn std::error::Error>> {
    check_side_replacement(SideReplacement::NeighborPhysics).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_side_sibling_preserves_cancelled_loot()
-> Result<(), Box<dyn std::error::Error>> {
    check_side_replacement(SideReplacement::SiblingLoot).await
}

async fn check_side_replacement(case: SideReplacement) -> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::{EventPriority, api::events::world::loot_generate::LootGenerateEvent};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ReplaceInput {
        pos: BlockPos,
        sibling: bool,
        physics: AtomicUsize,
        rolls: AtomicUsize,
    }

    impl ReplaceInput {
        fn replace(&self, world: &super::World) {
            let old = world.get_live_block_entity(&self.pos).unwrap();
            assert!(world.replace_block_entity(&old, packed_chest(self.pos)));
        }
    }

    impl EventRwHandler<BlockPhysicsEvent> for ReplaceInput {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if self.physics.fetch_add(1, Ordering::Relaxed) == 0 {
                if !self.sibling {
                    self.replace(&event.world);
                }
            } else {
                // Cancel only the replacement's events, allowing the original barrel's siblings.
                event.cancelled =
                    self.physics.load(Ordering::Relaxed) <= if self.sibling { 3 } else { 2 };
            }
            Box::pin(std::future::ready(()))
        }
    }

    impl EventRwHandler<LootGenerateEvent> for ReplaceInput {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            if self.rolls.fetch_add(1, Ordering::Relaxed) == 0 && self.sibling {
                event.cancelled = true;
                self.replace(
                    &server
                        .get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD),
                );
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, _) = loot_readers(&world, pos, LootCase::SideSingle).await?;
    let sibling = matches!(case, SideReplacement::SiblingLoot);
    if sibling {
        add_comparator_reader(&world, pos.north(), HorizontalFacing::South);
    }
    let handler = Arc::new(ReplaceInput {
        pos,
        sibling,
        physics: AtomicUsize::new(0),
        rolls: AtomicUsize::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<LootGenerateEvent, _>(handler.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<BlockPhysicsEvent, _>(handler.clone(), EventPriority::Normal, None);
    let original = trigger_loot_read(
        &world,
        pos,
        if matches!(case, SideReplacement::NeighborPhysics) {
            LootCase::NeighborSingle
        } else {
            LootCase::SideSingle
        },
    );
    flush_loot_replacement(&world, pos, original, LootCase::SideSingle);
    assert_eq!(handler.rolls.load(Ordering::Relaxed), usize::from(sibling));
    assert!(handler.physics.load(Ordering::Relaxed) >= if sibling { 3 } else { 2 });
    assert!(
        pending_record(&chunk, pos)
            .unwrap()
            .get_string("LootTable")
            .is_some()
    );
    assert!(world.get_live_block_entity(&pos).unwrap().has_loot_table());
    assert!(comparator_batch(&world, &chunk).is_empty());
    assert!(world.comparator_updates.is_empty());
    server.shutdown().await;
    Ok(())
}

async fn check_loot_replacement(case: LootCase) -> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    use crate::plugin::{EventPriority, api::events::world::loot_generate::LootGenerateEvent};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ReplaceOnLoot {
        case: LootCase,
        concurrent: bool,
        pos: BlockPos,
        physics: AtomicUsize,
        rolls: AtomicUsize,
        replacement: Arc<dyn crate::block::entities::BlockEntity>,
    }

    impl EventRwHandler<LootGenerateEvent> for ReplaceOnLoot {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world =
                    server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                if self.rolls.fetch_add(1, Ordering::Relaxed) != 0 {
                    return;
                }
                assert_eq!(
                    self.physics.load(Ordering::Relaxed),
                    usize::from(!self.case.template())
                );
                let old = world.get_live_block_entity(&self.pos).unwrap();
                assert!(old.has_loot_table());
                event.cancelled = true;
                replace_during_loot(self.concurrent, || {
                    if self.replacement.get_position() == self.pos {
                        assert!(world.replace_block_entity(&old, self.replacement.clone()));
                    } else {
                        replace_other_half(&world, &self.replacement);
                    }
                });
            })
        }
    }

    impl EventRwHandler<BlockPhysicsEvent> for ReplaceOnLoot {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if self.case.template() {
                self.physics.fetch_add(1, Ordering::Relaxed);
                event.cancelled = true;
            } else if event.block_pos == self.pos.west() {
                event.cancelled = self.physics.fetch_add(1, Ordering::Relaxed) >= 1;
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, powered_readers) = loot_readers(&world, pos, case).await?;
    let handler = Arc::new(ReplaceOnLoot {
        case,
        concurrent: case.changes_other_half()
            || matches!(case, LootCase::ConcurrentSingle | LootCase::ConcurrentPair),
        pos,
        physics: AtomicUsize::new(0),
        rolls: AtomicUsize::new(0),
        replacement: case.replacement(pos),
    });
    server
        .plugin_manager
        .register_blocking::<LootGenerateEvent, _>(handler.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<BlockPhysicsEvent, _>(handler.clone(), EventPriority::Normal, None);
    verify_loot_flush(&world, &chunk, pos, case);
    assert_eq!(handler.rolls.load(Ordering::Relaxed), 1);
    assert_eq!(
        handler.physics.load(Ordering::Relaxed),
        case.expected_events()
    );
    assert!(world.comparator_updates.is_empty());
    if let Some([west, east]) = powered_readers {
        assert_eq!(comparator_batch(&world, &chunk), [east]);
        assert!(!tick_comparator(&world, &east));
        assert_eq!(ComparatorBlock.get_output_level(&world, west), 8);
        assert_eq!(ComparatorBlock.get_output_level(&world, east), 0);
    } else {
        assert!(handler.replacement.has_loot_table());
        assert!(comparator_batch(&world, &chunk).is_empty());
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_lookup_respects_cancelled_rebuild() -> Result<(), Box<dyn std::error::Error>>
{
    check_reentrant_chest_lookup(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_chest_lookup_notifies_opposite_reader() -> Result<(), Box<dyn std::error::Error>> {
    check_reentrant_chest_lookup(true).await
}

async fn check_reentrant_chest_lookup(allow_east: bool) -> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct RebuildOnRemoval {
        pos: BlockPos,
        allow_east: bool,
        events: AtomicUsize,
    }

    impl EventRwHandler<BlockPhysicsEvent> for RebuildOnRemoval {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let east = self.pos.east().east();
                if event.block_pos != self.pos.west() && event.block_pos != east {
                    return;
                }
                if self.events.fetch_add(1, Ordering::Relaxed) == 0 {
                    assert!(event.world.get_live_block_entity(&self.pos).is_none());
                    assert!(event.world.get_block_entity(&self.pos).is_some());
                    event.cancelled = true;
                } else {
                    event.cancelled = !self.allow_east || event.block_pos != east;
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, [west, east]) = powered_chest_readers(&world, pos).await?;
    let handler = Arc::new(RebuildOnRemoval {
        pos,
        allow_east,
        events: AtomicUsize::new(0),
    });
    server.plugin_manager.register_blocking(
        handler.clone(),
        crate::plugin::EventPriority::Normal,
        None,
    );
    world.remove_block_entity(&pos);
    assert!(pending_record(&chunk, pos).is_some());
    let due = comparator_batch(&world, &chunk);
    if allow_east {
        assert_eq!(due, [east]);
        assert!(!tick_comparator(&world, &east));
    } else {
        assert!(due.is_empty(), "unexpected comparator ticks: {due:?}");
    }
    assert_eq!(handler.events.load(Ordering::Relaxed), 3);
    assert_eq!(ComparatorBlock.get_output_level(&world, west), 8);
    assert_eq!(
        ComparatorBlock.get_output_level(&world, east),
        if allow_east { 0 } else { 8 }
    );
    server.shutdown().await;
    Ok(())
}

struct ReplaceOtherHalf(BlockPos, std::sync::atomic::AtomicBool);

impl EventRwHandler<BlockPhysicsEvent> for ReplaceOtherHalf {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPhysicsEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
            if event.block_pos != self.0.west() {
                return;
            }
            if self.1.swap(true, std::sync::atomic::Ordering::Relaxed) {
                event.cancelled = true;
                return;
            }
            let other = self.0.east();
            let old = event.world.get_live_block_entity(&other).unwrap();
            let new = Arc::new(ChestBlockEntity::new(other));
            let inventory = new.clone().get_inventory().unwrap();
            for slot in 0..4 {
                inventory.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
            }
            assert!(event.world.replace_block_entity(&old, new));
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_cancellation_survives_other_half_replacement()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::blocks::redstone::{
        abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
    };
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let pos = BlockPos::new(8, 64, 8);
    let (chunk, readers) = powered_chest_readers(&world, pos).await?;
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceOtherHalf(pos, false.into())),
        crate::plugin::EventPriority::Normal,
        None,
    );
    let old = world.get_live_block_entity(&pos).unwrap();
    let nbt = world.get_block_entity_nbt(&pos).unwrap();
    let new = crate::block::entities::block_entity_from_nbt(&nbt).unwrap();
    assert!(world.restore_block_entity(Some(&old), &new, &nbt));
    assert_eq!(comparator_batch(&world, &chunk), [readers[1]]);
    assert!(tick_comparator(&world, &readers[1]));
    assert_eq!(ComparatorBlock.get_output_level(&world, readers[0]), 8);
    assert_eq!(ComparatorBlock.get_output_level(&world, readers[1]), 9);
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
    add_comparator_reader(&world, reader, HorizontalFacing::East);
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
    add_comparator_reader(&world, reader, facing);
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
    crate::block::blocks::lectern::LecternBlock::set_has_book(&world, &pos, true, None);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_hive_breaks_on_first_attempt() -> Result<(), Box<dyn std::error::Error>> {
    check_missing_hive_break(pumpkin_util::GameMode::Survival).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_hive_creative_veto_keeps_record_absent() -> Result<(), Box<dyn std::error::Error>>
{
    check_missing_hive_break(pumpkin_util::GameMode::Creative).await
}

async fn check_missing_hive_break(
    mode: pumpkin_util::GameMode,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::{EventPriority, api::events::block::block_break::BlockBreakEvent};
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Veto(AtomicBool);
    impl EventRwHandler<BlockBreakEvent> for Veto {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockBreakEvent,
        ) -> BoxFuture<'a, ()> {
            event.cancelled = self.0.load(Ordering::Relaxed);
            Box::pin(std::future::ready(()))
        }
    }
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    // Keep both attempts outside the randomized spawn protection area.
    let pos = BlockPos::new(world.level_info.load().spawn_x + 40, 64, 40);
    let chunk = load_test_chunk(&world, pos);
    let miner = server
        .spawn_simulated_player(&world, "HiveMiner", pos.north().north().to_f64(), mode)
        .await?;
    let veto = Arc::new(Veto(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking(veto.clone(), EventPriority::Normal, None);
    for block in [&Block::BEEHIVE, &Block::BEE_NEST] {
        world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
        assert!(world.get_live_block_entity(&pos).is_some());
        world.remove_block_entity(&pos);
        let mine = || miner.player().break_block(&world, &pos);
        veto.0.store(true, Ordering::Relaxed);
        assert!(!mine());
        assert_eq!(world.get_block(&pos), block);
        assert!(world.get_live_block_entity(&pos).is_none());
        assert!(pending_record(&chunk, pos).is_none());
        veto.0.store(false, Ordering::Relaxed);
        assert!(mine());
        assert_eq!(world.get_block(&pos), &Block::AIR);
        assert!(world.get_live_block_entity(&pos).is_none());
        assert!(pending_record(&chunk, pos).is_none());
    }
    server.shutdown().await;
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
    add_comparator_reader(&world, reader, HorizontalFacing::East);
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
async fn command_reload_only_schedules_the_current_owner() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::block::entities::command_block::CommandBlockEntity;
    use std::sync::atomic::Ordering;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let _chunk = load_test_chunk(&world, pos);
    let block = &Block::COMMAND_BLOCK;
    world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
    let original = world.get_block_entity(&pos).unwrap();
    let replacement = Arc::new(CommandBlockEntity::new(pos, false, false));
    world.add_block_entity(replacement.clone());
    let automatic = CommandBlockEntity::new(pos, false, false);
    automatic.auto.store(true, Ordering::Relaxed);
    let settings = super::block_entity_nbt(&automatic);
    assert!(!world.is_block_tick_scheduled(&pos, block));

    assert_eq!(world.load_nbt_into_block_entity(&original, &settings), None);
    assert!(!world.is_block_tick_scheduled(&pos, block));
    assert!(!replacement.auto.load(Ordering::Relaxed));

    assert_eq!(world.load_block_entity_nbt(pos, &settings), Some(true));
    assert!(replacement.condition_met.load(Ordering::Relaxed));
    assert!(world.is_block_tick_scheduled(&pos, block));
    world.level.shutdown().await;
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

fn add_comparator_reader(world: &Arc<super::World>, reader: BlockPos, facing: HorizontalFacing) {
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
    add_comparator_reader(&world, other.east(), HorizontalFacing::West);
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
    add_comparator_reader(&world, other.east(), HorizontalFacing::West);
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
    add_comparator_reader(&world, reader, HorizontalFacing::East);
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

    add_comparator_reader(&world, neighbor.east(), HorizontalFacing::West);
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
        world.finish_generated_blocks(world.pending_generation_chunks([loaded]));
        assert_eq!(
            world.get_block_state_id(&second.down()),
            Block::AIR.default_state.id
        );
    });
    world.finish_generated_blocks(world.pending_generation_chunks([]));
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
    world.finish_generated_blocks(world.pending_generation_chunks([owner]));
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
        world.finish_generated_blocks(world.pending_generation_chunks([owner]));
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
            world.finish_generated_blocks(world.pending_generation_chunks([owner]));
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
            world.finish_generated_blocks(world.pending_generation_chunks([owner]));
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
    world.migrate_pending_block_entities(pos.chunk_position());
    let reloaded = world.get_live_block_entity(&pos).ok_or("missing skull")?;
    for mut invalid in [
        block_record("minecraft:barrel", pos),
        block_record("minecraft:skull", other),
    ] {
        invalid.put_int("ForeignField", 99);
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .insert(pos, invalid);
        assert!(!world.clear_summon_blocks(&[(pos, skull), (other, skull)]));
        let restored = pending_record(&chunk, pos).unwrap();
        assert_eq!(restored.get_int("ForeignField"), None);
        assert!(
            world
                .get_live_block_entity(&pos)
                .is_some_and(|live| Arc::ptr_eq(&live, &reloaded))
        );
        assert_eq!(
            world.get_block_entity_custom_data(&pos, "test", "marker"),
            Some(pumpkin_nbt::tag::NbtTag::Int(42))
        );
    }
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
    let active = std::iter::once(chunk).collect();
    assert_eq!(world.tickable_entities(&entities, &active).len(), 1);
    assert!(!protector.prepare_mob_tick());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));

    let active = super::ActiveChunks::default();
    let other_folder = tempfile::tempdir()?;
    let other = crate::entity::ai::test_support::world(&other_folder);
    assert!(other.tickable_entities(&entities, &active).is_empty());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));
    other.level.shutdown().await;
    assert!(world.tickable_entities(&entities, &active).is_empty());
    assert!(world.level.is_chunk_retained(&chunk));
    assert!(!world.level.is_chunk_retained(&home.chunk_position()));

    let active = std::iter::once(chunk).collect();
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
        while !world
            .level
            .get_entity_chunk_sync(&chunk)
            .is_some_and(|c| c.live.load(std::sync::atomic::Ordering::Acquire))
        {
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
    let active: Arc<super::ActiveChunks> = Arc::new(std::iter::once(Vector2::new(0, 0)).collect());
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
    world.level.get_tick_data(
        &mut pumpkin_world::level::TickData::default(),
        &active.iter().copied().collect(),
        0,
    );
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
    world.level.get_tick_data(
        &mut pumpkin_world::level::TickData::default(),
        &active.iter().copied().collect(),
        0,
    );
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
    world.tick_chunks().await?;
    assert!(world.is_block_tick_scheduled(&pos, &Block::OBSERVER));

    wait_for_entities(&world, chunk).await?;
    world.tick_chunks().await?;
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
    world.level.load_entity_chunk(chunk).await?;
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
            world.tick_chunks().await?;
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Ok::<_, super::region::RegionAccessError>(())
    })
    .await??;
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
        world.tick_chunks().await?;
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
    let mut trace = Vec::new();
    for _ in 0..6 {
        world.tick_chunks().await?;
        trace.push(
            ObserverLikeProperties::from_state_id(world.get_block_state_id(&observer)).powered,
        );
    }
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
        world.tick_chunks().await?;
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
        let active = std::iter::once(chunk_pos).collect();
        assert!(world.block_entities_to_tick(&active).is_empty());
        let neighbor = ChunkData::empty_sync(1, 0);
        neighbor.set_block_absolute_y(0, 64, 8, log);
        world
            .level
            .loaded_chunks
            .insert(pos.east().chunk_position(), neighbor);
        for _ in 0..20 {
            world.tick_chunks().await?;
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

    // A retry queued by an in-progress save must not mask this chunk's
    // first active terrain migration.
    let entities = world.level.get_entity_chunk(chunk_pos).await;
    let saving = entities.activation_lock.lock().await;
    world.activate_generated_entities(chunk_pos);
    drop(saving);
    activate_heart_chunk(&world, chunk_pos);
    let heart = world
        .block_entities
        .get(&chunk_pos)
        .and_then(|entities| entities.get(&position).cloned())
        .ok_or("migration must register the heart before any lookup")?;
    let active = std::iter::once(chunk_pos).collect();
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
async fn moved_spawn_survives_either_chunk_unloading_first()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    for destination_first in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let cow: std::sync::Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        let source = cow.get_entity().chunk_pos.load();
        let uuid = cow.get_entity().entity_uuid;
        let chunk = world.level.get_entity_chunk(source).await;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(cow.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&cow));
        // The destination is in another region file. Flushing the source
        // alone must leave a recoverable record even before shutdown.
        cow.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
        let destination = cow.get_entity().chunk_pos.load();
        if destination_first {
            world.remove_entities_in_chunks([destination]).await;
            assert!(world.entities.load().is_empty());
        } else {
            world.remove_entities_in_chunks([source]).await;
            assert!(chunk.data.lock().unwrap().is_empty());
        }

        // Reopen before shutdown or a second unload can repair a stale origin.
        for order in [[source, destination], [destination, source]] {
            let reopened = test_world(&folder);
            for pos in order {
                let saved = reopened.level.load_entity_chunk(pos).await?;
                let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
                assert_eq!(loaded.len(), usize::from(pos == destination));
            }
            let entities = reopened.entities.load_full();
            assert!(
                matches!(&entities[..], [entity] if entity.get_entity().entity_uuid == uuid
                && entity.get_entity().chunk_pos.load() == destination)
            );
            reopened.level.shutdown().await;
        }
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn dormant_arrival_does_not_respawn_after_removal_or_a_second_move()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    for remove in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        let uuid = cow.get_entity().entity_uuid;
        let source = cow.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(source).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(cow.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&cow));
        cow.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
        let dormant = cow.get_entity().chunk_pos.load();
        world.remove_entities_in_chunks([source]).await;

        if remove {
            world.remove_entity(cow.as_ref());
        } else {
            cow.get_entity().set_pos(Vector3::new(1056.5, 64.0, 0.5));
        }
        let last = cow.get_entity().chunk_pos.load();
        world.snapshot_entities(true, &[]).await?;
        world.level.shutdown().await;

        let reopened = test_world(&folder);
        for pos in [dormant, source, last] {
            let saved = reopened.level.load_entity_chunk(pos).await?;
            reopened.activate_entity_chunk(&saved);
        }
        let entities = reopened.entities.load_full();
        assert_eq!(entities.len(), usize::from(!remove));
        if let Some(entity) = entities.first() {
            assert_eq!(entity.get_entity().entity_uuid, uuid);
            assert_eq!(entity.get_entity().chunk_pos.load(), last);
        }
        reopened.level.shutdown().await;
    }
    Ok(())
}

fn terrain_with_pending_spawns() -> pumpkin_world::chunk::ChunkData {
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::chunk::ChunkData;

    let terrain = ChunkData::empty(0, 0);
    let records = ["minecraft:chicken", "minecraft:chest_minecart"]
        .into_iter()
        .enumerate()
        .map(|(index, id)| {
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", id.to_owned());
            nbt.put_list(
                "Pos",
                vec![
                    NbtTag::Double(0.5),
                    NbtTag::Double(64.0),
                    NbtTag::Double(0.5),
                ],
            );
            let mut record = NbtCompound::new();
            if index == 0 {
                nbt.put_uuid("UUID", Uuid::from_u128(1));
                record.put_int("Group", 1);
            } else {
                nbt.put_long("LootTableSeed", 123);
                nbt.put_string(
                    "LootTable",
                    "minecraft:chests/abandoned_mineshaft".to_owned(),
                );
                record.put_bool("Finalize", false);
            }
            record.put_compound("Entity", nbt);
            record.put_string(
                "Biome",
                pumpkin_data::chunk::Biome::PLAINS.registry_id.to_owned(),
            );
            NbtTag::Compound(record)
        })
        .collect();
    let mut tags = terrain.preserved_tags.lock().unwrap();
    tags.put_long("PumpkinGenerationBatch", 42);
    tags.put_list("PumpkinGenerationEntities", records);
    drop(tags);
    let terrain = ChunkData::internal_from_bytes(
        &terrain.internal_to_pump_bytes().unwrap(),
        Vector2::new(0, 0),
    )
    .unwrap();
    assert_eq!(
        terrain
            .pending_generated_entities(&pumpkin_world::chunk::ChunkEntityData::default())
            .unwrap()
            .1
            .len(),
        2
    );
    terrain.mark_dirty(true);
    terrain
}

#[tokio::test]
async fn shutdown_persists_unvisited_spawns_as_normal_entities()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    world
        .level
        .write_chunks(vec![(pos, Arc::new(terrain_with_pending_spawns()))])
        .await;
    world.shutdown().await?;

    let reopened = test_world(&folder);
    let chunk = reopened.level.load_entity_chunk(pos).await?;
    let records = chunk.data.lock().unwrap().clone();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].get_uuid("UUID"), Some(Uuid::from_u128(1)));
    assert_eq!(
        records[1].get_string("id"),
        Some("minecraft:chest_minecart")
    );
    assert_eq!(records[1].get_long("LootTableSeed"), Some(123));
    assert!(records[1].get_uuid("UUID").is_some());
    reopened.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unvisited_structure_spawn_can_be_cancelled_after_reopening()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::api::events::{EventPriority, entity::entity_spawn::EntitySpawnEvent};
    use pumpkin_data::dimension::Dimension;

    struct Cancel;
    impl EventRwHandler<EntitySpawnEvent> for Cancel {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            event.cancelled = true;
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.create_world("arena".into(), Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    world
        .level
        .write_chunks(vec![(pos, Arc::new(terrain_with_pending_spawns()))])
        .await;
    server.unload_world("arena").await?;
    server
        .plugin_manager
        .register_blocking(Arc::new(Cancel), EventPriority::Normal, None);
    let reopened = server.create_world("arena".into(), Dimension::OVERWORLD);
    let chunk = reopened.level.load_entity_chunk(pos).await?;
    let loaded = reopened.activate_entity_chunk(&chunk).unwrap();
    assert!(matches!(&loaded[..], [mob] if mob.get_entity().entity_uuid == Uuid::from_u128(1)));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn shutdown_retires_saved_spawns_before_an_older_server_drops_the_receipt()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = world.level.load_entity_chunk(pos).await?;
    let mut cart = NbtCompound::new();
    cart.put_string("id", "minecraft:chest_minecart".to_owned());
    cart.put_uuid("UUID", Uuid::from_u128(2));
    chunk.finish_generation(42, vec![cart.clone()]);
    world
        .level
        .write_chunks(vec![(pos, Arc::new(terrain_with_pending_spawns()))])
        .await;
    world.shutdown().await?;

    let reopened = test_world(&folder);
    let chunk = reopened.level.load_entity_chunk(pos).await?;
    assert_eq!(*chunk.data.lock().unwrap(), vec![cart]);
    assert!(!has_replayable_batch(&reopened, pos).await?);
    reopened.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn unload_keeps_pending_spawns_when_the_entity_file_is_unreadable()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::dimension::Dimension;

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.create_world("arena".into(), Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    let path = unsupported_entity_file(&world, pos)?;
    let original = std::fs::read(&path)?;
    world
        .level
        .write_chunks(vec![(pos, Arc::new(terrain_with_pending_spawns()))])
        .await;
    assert!(server.unload_world("arena").await.is_err());
    assert!(server.get_world_by_name("arena").is_none());
    assert!(world.level.world_portal.load().is_none());
    assert_eq!(std::fs::read(path)?, original);

    let reopened = server.create_world("arena".into(), Dimension::OVERWORLD);
    assert!(has_replayable_batch(&reopened, pos).await?);
    server.shutdown().await;
    Ok(())
}

async fn has_replayable_batch(
    world: &super::World,
    pos: Vector2<i32>,
) -> Result<bool, Box<dyn std::error::Error>> {
    use pumpkin_world::chunk::{
        ChunkEntityData,
        io::{FileIO, LoadedData},
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    world
        .level
        .chunk_saver
        .fetch_chunks(&world.level.level_folder, &[pos], tx)
        .await;
    let Some(LoadedData::Loaded(terrain)) = rx.recv().await else {
        return Err("missing saved terrain".into());
    };
    // Older servers rewrite the entity file without PumpkinAppliedGeneration.
    Ok(terrain
        .pending_generated_entities(&ChunkEntityData::default())
        .is_some())
}

fn cow_for_save_test(world: &Arc<super::World>, x: f64) -> Arc<dyn crate::entity::EntityBase> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(x, 64.0, 0.5),
        &EntityType::COW,
    ))
}

#[tokio::test]
async fn generated_jockey_receipt_saves_a_new_mount_once() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::ai::test_support::world as test_world;

    for existing in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let rider = cow_for_save_test(&world, 0.5);
        let mount = cow_for_save_test(&world, if existing { 16.5 } else { 0.5 });
        let pos = rider.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(pos).await?;
        world.activate_entity_chunk(&chunk);
        if existing {
            world.spawn_entity_non_save(mount.clone());
        }
        rider
            .get_mob()
            .unwrap()
            .get_mob_entity()
            .set_pending_vehicle(mount.clone());
        let mut finalized = Vec::new();
        world.spawn_generated_entity(&rider, &mut finalized, || world.spawn_entity(rider.clone()));
        assert!(
            mount
                .get_entity()
                .has_passenger(rider.get_entity().entity_id)
        );
        world.record_generated_entities(&chunk, 1, &finalized);
        world
            .level
            .sync_generated_entities(std::iter::once(&chunk))
            .await?;

        let reopened = test_world(&folder);
        let saved = reopened.level.load_entity_chunk(pos).await?;
        assert_eq!(saved.data.lock().unwrap().len(), 1);
        let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
        assert_eq!(loaded.len(), if existing { 1 } else { 2 });
        let restored = loaded
            .iter()
            .find(|mob| mob.get_entity().entity_uuid == rider.get_entity().entity_uuid)
            .ok_or("missing rider")?;
        assert_eq!(
            restored
                .get_entity()
                .get_vehicle()
                .map(|vehicle| vehicle.get_entity().entity_uuid),
            (!existing).then_some(mount.get_entity().entity_uuid)
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

async fn save_then_dismount_generated_rider(
    world: &Arc<super::World>,
    vehicle: &Arc<dyn crate::entity::EntityBase>,
) -> Result<Arc<dyn crate::entity::EntityBase>, Box<dyn std::error::Error>> {
    let rider = cow_for_save_test(world, 0.5);
    let source = rider.get_entity().chunk_pos.load();
    let chunk = world.level.load_entity_chunk(source).await?;
    world.activate_entity_chunk(&chunk);
    world.spawn_entity_non_save(rider.clone());
    world.record_generated_entities(&chunk, 1, std::slice::from_ref(&rider));
    rider.get_entity().set_pos(vehicle.get_entity().pos.load());
    vehicle
        .get_entity()
        .add_passenger_silently(vehicle.clone(), rider.clone());
    world.remove_entities_in_chunks([source]).await;
    let arrival = world
        .level
        .load_entity_chunk(vehicle.get_entity().chunk_pos.load())
        .await?;
    assert!(
        arrival.data.lock().unwrap()[0]
            .get_list("Passengers")
            .is_some()
    );
    vehicle
        .get_entity()
        .remove_passenger_sync(rider.get_entity().entity_id);
    Ok(rider)
}

#[tokio::test]
async fn generated_passenger_cannot_return_from_a_dormant_vehicle()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let vehicle = cow_for_save_test(&world, 528.5);
    let dormant = vehicle.get_entity().chunk_pos.load();
    world.spawn_entity_non_save(vehicle.clone());
    let rider = save_then_dismount_generated_rider(&world, &vehicle).await?;
    rider.get_entity().set_pos(Vector3::new(1056.5, 64.0, 0.5));
    let last = rider.get_entity().chunk_pos.load();
    world.remove_entities_in_chunks([last]).await;
    let reopened = test_world(&folder);
    for (pos, expected) in [(dormant, vehicle), (last, rider)] {
        let saved = reopened.level.load_entity_chunk(pos).await?;
        let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
        assert!(
            matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == expected.get_entity().entity_uuid)
        );
    }
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_rider_moves_its_vehicle_out_of_each_saved_chunk()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::level::EntityMove;

    for generated_vehicle in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 16.5);
        let first = vehicle.get_entity().chunk_pos.load();
        world.spawn_entity_non_save(vehicle.clone());
        if generated_vehicle {
            let chunk = world.level.load_entity_chunk(first).await?;
            world.activate_entity_chunk(&chunk);
            world.record_generated_entities(&chunk, 1, std::slice::from_ref(&vehicle));
            world
                .level
                .sync_generated_entities(std::iter::once(&chunk))
                .await?;
        }
        vehicle.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
        let dormant = vehicle.get_entity().chunk_pos.load();
        let rider = save_then_dismount_generated_rider(&world, &vehicle).await?;
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), rider.clone());
        for entity in [&vehicle, &rider] {
            entity.get_entity().set_pos(Vector3::new(1056.5, 64.0, 0.5));
        }
        world.remove_entities_in_chunks([dormant]).await;

        let reopened = test_world(&folder);
        for pos in [first, dormant] {
            let saved = reopened.level.load_entity_chunk(pos).await?;
            assert!(saved.data.lock().unwrap().is_empty(), "{pos:?}");
        }
        let last = vehicle.get_entity().chunk_pos.load();
        let saved = reopened.level.load_entity_chunk(last).await?;
        let records = saved.data.lock().unwrap().clone();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].get_uuid("UUID"),
            Some(vehicle.get_entity().entity_uuid)
        );
        assert!(EntityMove::contains(
            &records[0],
            rider.get_entity().entity_uuid
        ));
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

async fn move_generated_vehicle(
    world: &Arc<super::World>,
    vehicle: &Arc<dyn crate::entity::EntityBase>,
    rider: &Arc<dyn crate::entity::EntityBase>,
) -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector3::Vector3;

    let source = vehicle.get_entity().chunk_pos.load();
    let chunk = world.level.load_entity_chunk(source).await?;
    world.activate_entity_chunk(&chunk);
    world.spawn_entity_non_save(vehicle.clone());
    world.record_generated_entities(&chunk, 1, std::slice::from_ref(vehicle));
    world.spawn_entity_non_save(rider.clone());
    vehicle
        .get_entity()
        .add_passenger_silently(vehicle.clone(), rider.clone());
    for entity in [vehicle, rider] {
        entity.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
    }
    world.remove_entities_in_chunks([source]).await;
    vehicle
        .get_entity()
        .remove_passenger_sync(rider.get_entity().entity_id);
    Ok(())
}

#[tokio::test]
async fn arriving_rider_preserves_a_dismounted_passenger_in_the_destination()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let vehicle = cow_for_save_test(&world, 0.5);
    let former = cow_for_save_test(&world, 0.5);
    move_generated_vehicle(&world, &vehicle, &former).await?;
    let destination = vehicle.get_entity().chunk_pos.load();
    let rider = cow_for_save_test(&world, 16.5);
    let origin = rider.get_entity().chunk_pos.load();
    let chunk = world.level.load_entity_chunk(origin).await?;
    world.activate_entity_chunk(&chunk);
    world.spawn_entity_non_save(rider.clone());
    world.record_generated_entities(&chunk, 1, std::slice::from_ref(&rider));
    rider.get_entity().set_pos(vehicle.get_entity().pos.load());
    vehicle
        .get_entity()
        .add_passenger_silently(vehicle.clone(), rider.clone());
    world.remove_entities_in_chunks([origin]).await;

    let reopened = test_world(&folder);
    let saved = reopened.level.load_entity_chunk(destination).await?;
    let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
    assert_eq!(loaded.len(), 3);
    assert!(loaded.iter().any(|entity| {
        entity.get_entity().entity_uuid == former.get_entity().entity_uuid
            && !entity.get_entity().has_vehicle()
    }));
    assert!(loaded.iter().any(|entity| {
        entity.get_entity().entity_uuid == rider.get_entity().entity_uuid
            && entity.get_entity().get_vehicle().is_some_and(|parent| {
                parent.get_entity().entity_uuid == vehicle.get_entity().entity_uuid
            })
    }));
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn moving_generated_vehicle_keeps_dismounted_rider_durable()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::{chunk::io::Dirtiable, level::EntityMove};

    for interrupted in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 0.5);
        let rider = cow_for_save_test(&world, 0.5);
        move_generated_vehicle(&world, &vehicle, &rider).await?;
        let origin = vehicle.get_entity().chunk_pos.load();
        vehicle
            .get_entity()
            .set_pos(Vector3::new(1056.5, 64.0, 0.5));
        if interrupted {
            let destination = vehicle.get_entity().chunk_pos.load();
            let uuid = vehicle.get_entity().entity_uuid;
            let transaction = Uuid::new_v4();
            let chunk = world.level.load_entity_chunk(destination).await?;
            world
                .level
                .record_entity_moves(vec![EntityMove {
                    origin: [origin.x, origin.y],
                    destination: [destination.x, destination.y],
                    uuid,
                    root: uuid,
                    transaction,
                }])
                .await?;
            let mut record = NbtCompound::new();
            vehicle.write_nbt(&mut record);
            record.put_uuid("PumpkinMove", transaction);
            chunk.data.lock().unwrap().push(record);
            chunk.mark_dirty(true);
            world
                .level
                .sync_entity_chunks(&[(destination, chunk)])
                .await?;
        } else {
            world.snapshot_entities(true, &[]).await?;
        }

        // Reopen before the next ordinary chunk flush could save the rider.
        let reopened = test_world(&folder);
        for expected in [rider, vehicle] {
            let pos = expected.get_entity().chunk_pos.load();
            let saved = reopened.level.load_entity_chunk(pos).await?;
            let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
            assert!(
                matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == expected.get_entity().entity_uuid)
            );
        }
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn blocked_ordinary_rider_preserves_its_dormant_generated_vehicle()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let vehicle = cow_for_save_test(&world, 0.5);
    let rider = cow_for_save_test(&world, 0.5);
    move_generated_vehicle(&world, &vehicle, &rider).await?;
    let dormant = vehicle.get_entity().chunk_pos.load();
    let path = unsupported_entity_file(&world, Vector2::new(2, 0))?;
    let original = std::fs::read(&path)?;
    rider.get_entity().set_pos(Vector3::new(1024.5, 64.0, 0.5));
    vehicle.get_entity().set_pos(Vector3::new(16.5, 64.0, 0.5));
    assert!(world.save_for_shutdown().await.is_err());
    world.close_storage().await?;
    assert_eq!(std::fs::read(&path)?, original);

    let reopened = test_world(&folder);
    let saved = reopened.level.load_entity_chunk(dormant).await?;
    let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
    assert_eq!(loaded.len(), 2);
    assert!(loaded.iter().any(|entity| {
        entity.get_entity().entity_uuid == rider.get_entity().entity_uuid
            && entity.get_entity().get_vehicle().is_some_and(|parent| {
                parent.get_entity().entity_uuid == vehicle.get_entity().entity_uuid
            })
    }));
    let destination = vehicle.get_entity().chunk_pos.load();
    let moved = reopened.level.load_entity_chunk(destination).await?;
    assert!(moved.data.lock().unwrap().is_empty());
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn failed_destination_flush_retries_before_an_unrelated_transfer()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::{format::pump::PumpFile, io::RegionFile};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let first = cow_for_save_test(&world, 0.5);
    let second = cow_for_save_test(&world, 16.5);
    let origin = first.get_entity().chunk_pos.load();
    let other = second.get_entity().chunk_pos.load();
    for cow in [&first, &second] {
        let pos = cow.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(pos).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(cow.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(cow));
    }
    first.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
    let blocked = first.get_entity().chunk_pos.load();
    // Open the empty region first so only the write fails.
    world.level.load_entity_chunk(blocked).await?;
    let path = world
        .level
        .level_folder
        .entities_folder
        .join(PumpFile::file_name(Vector2::new(1, 0)));
    std::fs::create_dir_all(&path)?;
    assert!(world.snapshot_entities(true, &[]).await.is_err());
    let journal = world
        .level
        .level_folder
        .dim_folder
        .join("data/pumpkin_entity_moves.json");
    assert!(journal.exists());
    std::fs::remove_dir(&path)?;
    first.get_entity().set_pos(Vector3::new(1056.5, 64.0, 0.5));
    second.get_entity().set_pos(Vector3::new(1584.5, 64.0, 0.5));
    world.remove_entities_in_chunks([other]).await;
    assert!(!journal.exists());
    world.snapshot_entities(true, &[]).await?;

    let reopened = test_world(&folder);
    for pos in [origin, blocked, other] {
        let saved = reopened.level.load_entity_chunk(pos).await?;
        assert!(saved.data.lock().unwrap().is_empty());
    }
    for expected in [first, second] {
        let pos = expected.get_entity().chunk_pos.load();
        let saved = reopened.level.load_entity_chunk(pos).await?;
        let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
        assert!(
            matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == expected.get_entity().entity_uuid)
        );
    }
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn activating_a_destination_during_an_origin_retry_cannot_revive_a_removed_mob()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::{format::pump::PumpFile, io::RegionFile};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cow = cow_for_save_test(&world, 0.5);
    let origin = cow.get_entity().chunk_pos.load();
    let source = world.level.load_entity_chunk(origin).await?;
    world.activate_entity_chunk(&source);
    world.spawn_entity_non_save(cow.clone());
    world
        .generated_spawns
        .track(origin, std::slice::from_ref(&cow));
    let other = Vector2::new(65, 0);
    world.level.load_entity_chunk(other).await?;

    // Only the origin flush fails. The destination already has the mob on disk.
    let path = world
        .level
        .level_folder
        .entities_folder
        .join(PumpFile::file_name(origin));
    std::fs::create_dir_all(&path)?;
    cow.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
    assert!(world.snapshot_entities(true, &[]).await.is_err());
    std::fs::remove_dir(&path)?;
    let destination = world
        .level
        .load_entity_chunk(cow.get_entity().chunk_pos.load())
        .await?;
    assert_eq!(destination.data.lock().unwrap().len(), 1);
    world.remove_entity(cow.as_ref());

    // The retry task cannot run on this thread until we yield to it.
    let mut retry = std::pin::pin!(world.remove_entities_in_chunks([other]));
    assert!(futures::poll!(&mut retry).is_pending());
    let activated = world
        .activate_entity_chunk(&destination)
        .ok_or("missing activation")?;
    assert!(activated.is_empty());
    retry.await;
    assert!(world.entities.load().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn blocked_passenger_survives_a_fresh_vehicle_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    for (live, moved) in [(false, false), (true, false), (false, true)] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let root = cow_for_save_test(&world, 528.5);
        let vehicle = cow_for_save_test(&world, 528.5);
        let sibling = cow_for_save_test(&world, 528.5);
        let vehicle_pos = root.get_entity().chunk_pos.load();
        if live {
            world.activate_entity_chunk(&world.level.load_entity_chunk(vehicle_pos).await?);
        }
        world.spawn_entity_non_save(root.clone());
        for entity in [&vehicle, &sibling] {
            world.spawn_entity_non_save(entity.clone());
            root.get_entity()
                .add_passenger_silently(root.clone(), entity.clone());
        }
        let rider = save_then_dismount_generated_rider(&world, &vehicle).await?;
        let path = unsupported_entity_file(&world, Vector2::new(2, 0))?;
        let original = std::fs::read(&path)?;
        rider.get_entity().set_pos(Vector3::new(1024.5, 64.0, 0.5));
        root.get_entity()
            .remove_passenger_sync(sibling.get_entity().entity_id);
        sibling.get_entity().set_pos(Vector3::new(16.5, 64.0, 0.5));
        if moved {
            root.get_entity()
                .remove_passenger_sync(vehicle.get_entity().entity_id);
            for entity in [&root, &vehicle] {
                entity.get_entity().set_pos(Vector3::new(32.5, 64.0, 0.5));
            }
        }
        assert!(world.save_for_shutdown().await.is_err());
        world.close_storage().await?;
        assert_eq!(std::fs::read(&path)?, original);

        let reopened = test_world(&folder);
        let saved = reopened.level.load_entity_chunk(vehicle_pos).await?;
        assert_eq!(saved.data.lock().unwrap().len(), 1);
        let entities = reopened.activate_entity_chunk(&saved).unwrap_or_default();
        assert_eq!(entities.len(), 3);
        let passenger = entities
            .iter()
            .find(|entity| entity.get_entity().entity_uuid == rider.get_entity().entity_uuid)
            .ok_or("missing saved passenger")?;
        let parent = passenger
            .get_entity()
            .get_vehicle()
            .ok_or("passenger lost its vehicle")?;
        assert_eq!(
            parent.get_entity().entity_uuid,
            vehicle.get_entity().entity_uuid
        );
        let other = reopened
            .level
            .load_entity_chunk(sibling.get_entity().chunk_pos.load())
            .await?;
        let loaded = reopened.activate_entity_chunk(&other).unwrap_or_default();
        assert!(
            matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == sibling.get_entity().entity_uuid)
        );
        if moved {
            let destination = reopened
                .level
                .load_entity_chunk(root.get_entity().chunk_pos.load())
                .await?;
            assert!(destination.data.lock().unwrap().is_empty());
        }
        reopened.level.shutdown().await;
    }
    Ok(())
}

fn unsupported_entity_file(
    world: &super::World,
    region: Vector2<i32>,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    use pumpkin_world::chunk::{format::pump::PumpFile, io::RegionFile};

    let path = world
        .level
        .level_folder
        .entities_folder
        .join(PumpFile::file_name(region));
    let mut unsupported = NbtCompound::new();
    unsupported.put_int("DataVersion", i32::MAX);
    let mut file = PumpFile::open(&path, region)?;
    file.stage_chunk(
        0,
        PumpFile::encode_chunk(pumpkin_nbt::Nbt::from(unsupported).write(), &())?,
    );
    file.flush(true)?;
    Ok(path)
}

#[tokio::test]
async fn unsupported_entity_chunk_preserves_source_and_allows_unrelated_saves()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let path = unsupported_entity_file(&world, Vector2::new(1, 0))?;
    let original = std::fs::read(&path)?;
    let moved = cow_for_save_test(&world, 0.5);
    let safe = cow_for_save_test(&world, 16.5);
    let source = moved.get_entity().chunk_pos.load();
    let other = safe.get_entity().chunk_pos.load();
    let chunk = world.level.load_entity_chunk(source).await?;
    world.activate_entity_chunk(&chunk);
    world.spawn_entity_non_save(moved.clone());
    world.record_generated_entities(&chunk, 1, std::slice::from_ref(&moved));
    moved.get_entity().set_pos(Vector3::new(512.5, 64.0, 0.5));
    world.spawn_entity_non_save(safe.clone());
    assert!(world.save_for_shutdown().await.is_err());
    world.close_storage().await?;
    assert_eq!(std::fs::read(&path)?, original);

    let reopened = test_world(&folder);
    for (pos, expected) in [(source, moved), (other, safe)] {
        let saved = reopened.level.load_entity_chunk(pos).await?;
        let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
        assert!(
            matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == expected.get_entity().entity_uuid)
        );
    }
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_terrain_does_not_hold_up_ready_entity_chunks()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::{chunk::ChunkData, cylindrical_chunk_iterator::Cylindrical};
    use std::{num::NonZeroU8, time::Duration};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "WaitingForLand")?;
    let delayed = Vector2::new(4096, 0);
    let ready = Vector2::new(4097, 0);
    player
        .watched_section
        .store(Cylindrical::new(delayed, NonZeroU8::new(3).unwrap()));
    world.level.mark_chunks_as_newly_watched(&[delayed, ready]);
    let first = world.level.get_entity_chunk(delayed).await;
    let second = world.level.get_entity_chunk(ready).await;
    world
        .level
        .loaded_chunks
        .insert(ready, ChunkData::empty_sync(ready.x, ready.y));
    world.spawn_world_entity_chunks(player.clone(), vec![delayed, ready]);
    tokio::time::timeout(Duration::from_secs(5), async {
        while second.live_revision().is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(first.live_revision().is_none());
    assert!(world.level.mark_chunk_as_not_watched(delayed));
    assert!(!world.level.is_chunk_retained(&delayed));
    world
        .level
        .loaded_chunks
        .insert(delayed, ChunkData::empty_sync(delayed.x, delayed.y));
    world.activate_generated_entities(delayed);
    assert!(first.live_revision().is_none());
    assert!(!world.waiting_for_terrain.contains_key(&delayed));

    // Another viewer retains this chunk after the original player moves away.
    world.level.mark_chunks_as_newly_watched(&[delayed]);
    player.watched_section.store(Cylindrical::new(
        Vector2::new(0, 0),
        NonZeroU8::new(3).unwrap(),
    ));
    world.activate_watched_chunk(&player, &first, delayed).await;
    assert!(first.live_revision().is_none());
    world.level.mark_chunk_as_not_watched(delayed);
    world.level.mark_chunk_as_not_watched(ready);
    player.client.java().ok_or("missing Java client")?.close();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unload_defers_if_another_spawn_moved_during_the_transfer()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let source = Vector2::new(0, 0);
    let chunk = world.level.load_entity_chunk(source).await?;
    world.activate_entity_chunk(&chunk);
    let cows: [Arc<dyn EntityBase>; 2] = [0.5, 1.5].map(|x| {
        let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0, 0.5),
            &EntityType::COW,
        ));
        world.spawn_entity_non_save(cow.clone());
        cow
    });
    world.record_generated_entities(&chunk, 1, &cows);
    cows[0].get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
    let mut unload = std::pin::pin!(world.remove_entities_in_chunks([source]));
    assert!(futures::poll!(&mut unload).is_pending());
    cows[1]
        .get_entity()
        .set_pos(Vector3::new(1056.5, 64.0, 0.5));
    unload.await;
    assert!(chunk.live_revision().is_some());
    world.remove_entities_in_chunks([source]).await;
    assert!(chunk.live_revision().is_none());
    let reopened = test_world(&folder);
    for cow in &cows {
        let saved = reopened
            .level
            .load_entity_chunk(cow.get_entity().chunk_pos.load())
            .await?;
        let loaded = reopened.activate_entity_chunk(&saved).unwrap_or_default();
        assert!(
            matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == cow.get_entity().entity_uuid)
        );
    }
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn entity_saves_do_not_replace_records_during_activation()
-> Result<(), Box<dyn std::error::Error>> {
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
    let chunk = world.level.get_entity_chunk(pos).await;
    world.activate_entity_chunk(&chunk);
    world.spawn_entity_non_save(cow);

    let registration = chunk.activation_lock.lock().await;
    assert!(world.snapshot_entities(true, &[]).await.is_err());
    world.remove_entities_in_chunks([pos]).await;
    assert_eq!(world.entities.load().len(), 1);
    assert!(chunk.data.lock().unwrap().is_empty());
    drop(registration);

    world.snapshot_entities(true, &[]).await?;
    assert_eq!(chunk.data.lock().unwrap().len(), 1);
    world.remove_entities_in_chunks([pos]).await;
    assert!(world.entities.load().is_empty());
    assert_eq!(chunk.data.lock().unwrap().len(), 1);
    world.level.shutdown().await;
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

    let chunk = world.level.get_entity_chunk(pos).await;
    // Watch the chunk as soon as the unload selects it. A disk read can
    // finish in one poll, so it cannot reliably pause the unload here.
    let chunks = std::iter::once(pos).chain(std::iter::from_fn(|| {
        world.level.mark_chunks_as_newly_watched(&[pos]);
        assert!(world.activate_entity_chunk(&chunk).is_some());
        None
    }));
    let save = world.dimension_data_save_lock.lock().await;
    let mut unload = std::pin::pin!(world.remove_entities_in_chunks(chunks));
    assert!(futures::poll!(&mut unload).is_pending());
    assert!(
        world
            .entities
            .load()
            .iter()
            .any(|e| e.get_entity().entity_uuid == uuid)
    );
    drop(save);
    unload.await;

    assert!(
        matches!(&world.entities.load()[..], [entity] if entity.get_entity().entity_uuid == uuid)
    );
    assert!(world.activate_entity_chunk(&chunk).is_none());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn entity_chunk_request_can_retry_after_a_read_error()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::{
        chunk::{ChunkData, format::pump::PumpFile, io::RegionFile},
        level::TickData,
        tick::TickPriority,
    };

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = Vector2::new(0, 0);
    world
        .level
        .insert_loaded_chunk(pos, ChunkData::empty_sync(0, 0));
    let path = world
        .level
        .level_folder
        .entities_folder
        .join(PumpFile::file_name(pos));
    std::fs::create_dir(&path)?;
    let active = std::iter::once(pos).collect();
    let mut ticks = TickData::default();
    world.schedule_block_tick(
        &Block::OBSERVER,
        BlockPos::new(1, 64, 1),
        1,
        TickPriority::Normal,
    );
    let request = || async {
        world.request_entity_chunk(pos);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while world.pending_entity_chunks.lock().unwrap().contains(&pos) {
                tokio::task::yield_now().await;
            }
        })
        .await
    };
    request().await?;
    assert!(world.level.get_entity_chunk_sync(&pos).is_none());
    world.level.get_tick_data(&mut ticks, &active, 0);
    assert!(ticks.block_ticks.is_empty());
    assert_eq!(ticks.chunks_waiting_for_entities, [pos]);

    std::fs::remove_dir(path)?;
    request().await?;
    world.level.get_tick_data(&mut ticks, &active, 0);
    assert_eq!(ticks.block_ticks.len(), 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn entity_chunk_activation_cannot_publish_an_uncached_placeholder() {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector2::Vector2;
    use std::sync::Arc;

    let folder = tempfile::tempdir().unwrap();
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let placeholder = Arc::new(pumpkin_world::chunk::ChunkEntityData::default());
    assert!(world.activate_entity_chunk(&placeholder).is_none());
    assert!(world.level.get_entity_chunk_sync(&pos).is_none());

    let valid = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&placeholder).is_none());
    assert!(world.activate_entity_chunk(&valid).is_some());
    world.level.shutdown().await;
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
async fn regional_spawning_advances_inhabited_time_outside_spawn_range()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, ai::test_support};
    use crate::world::natural_spawner::SpawnState;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::chunk::ChunkData;
    use std::sync::atomic::Ordering::Relaxed;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Spawner")?;
    player
        .get_entity()
        .set_pos(BlockPos::new(8, 64, 8).to_f64());
    let near = Vector2::new(0, 0);
    let far = Vector2::new(12, 0);
    for pos in [near, far] {
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
    }
    world
        .spawn_state
        .store(Arc::new(SpawnState::new(289, &world.entities, &world)));
    let ticks = world.plan_chunk_weather_and_spawning(
        [near, far].into_iter().collect(),
        0,
        false,
        true,
        None,
    );
    assert!(!ticks.spawn_list.is_empty());
    assert_eq!(ticks.spawning_chunks, [near]);
    world.apply_weather_and_spawning(ticks);
    for pos in [near, far] {
        assert_eq!(
            world
                .level
                .read_chunk_sync(&pos, |c| c.inhabited_time.load(Relaxed)),
            Some(1),
            "{pos:?}"
        );
    }
    server.shutdown().await;
    Ok(())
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
    let categories = spawn_list_for_tick(super::spawn_persistent(&world), &state, true, false);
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
    let categories = spawn_list_for_tick(super::spawn_persistent(&world), &state, true, false);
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

pub(super) fn set_test_ticket(world: &super::World, chunk_pos: Vector2<i32>, add: bool) {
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

#[tokio::test]
async fn hive_cleanup_excludes_bees_already_being_saved_as_entities()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        block::entities::beehive::BeehiveBlockEntity,
        entity::{Entity, EntityBase, passive::bee::BeeEntity},
    };
    use pumpkin_data::entity::EntityType;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(16, 64, 8);
    load_test_chunk(&world, pos);
    world.set_block_state(
        &pos,
        Block::BEEHIVE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let owner = world.get_live_block_entity(&pos).unwrap();
    let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>().unwrap();
    let bee = BeeEntity::new(Entity::new(
        world.clone(),
        pos.west().to_centered_f64(),
        &EntityType::BEE,
    ));
    let key = bee.get_entity().chunk_pos.load();
    assert!(world.spawn_entity(bee.clone()));
    let mut unload = std::pin::pin!(world.remove_entities_in_chunks([key]));
    assert!(futures::poll!(&mut unload).is_pending());
    assert!(world.get_entity_by_id(bee.get_entity().entity_id).is_none());
    hive.add_occupant(&world, &bee);
    world.level.mark_chunks_as_newly_watched(&[key]);
    world.level.spawn_entity_generation(key);
    unload.await;
    let chunk = world.level.get_entity_chunk_sync(&key).unwrap();
    world.activate_entity_chunk(&chunk);
    assert_eq!((hive.occupant_count(), world.entities.load().len()), (0, 1));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn hive_cleanup_freezes_admission_and_release_in_published_chunks()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        block::entities::beehive::BeehiveBlockEntity,
        entity::{Entity, EntityBase, passive::bee::BeeEntity},
    };
    use pumpkin_data::entity::EntityType;
    use std::{
        sync::{atomic::AtomicI32, mpsc},
        time::Duration,
    };

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = load_test_chunk(&world, pos);
    let state = Block::BEEHIVE.default_state.id;
    world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    let owner = world.get_live_block_entity(&pos).unwrap();
    let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>().unwrap();
    let spawn = || {
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        assert!(world.spawn_entity(bee.clone()));
        bee
    };
    hive.add_occupant(&world, &spawn());
    let incoming = spawn();
    let (captured_tx, captured_rx) = mpsc::channel();
    let pause = Arc::new(PausedSnapshot {
        value: AtomicI32::new(1),
        captured: captured_tx,
        resume: Mutex::new(None),
    });
    chunk.set_block_absolute_y(1, 64, 1, Block::CHEST.default_state.id);
    world.add_block_entity(pause.clone());
    let (resume_tx, resume_rx) = mpsc::channel();
    *pause.resume.lock().unwrap() = Some(resume_rx);
    chunk.mark_dirty(true);
    let observed = std::thread::scope(|scope| {
        scope.spawn(|| world.sync_block_entities_to_chunk(&chunk, true));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        hive.empty_all_living_from_hive(&world, state, None);
        let remaining = hive.occupant_count();
        hive.add_occupant(&world, &incoming);
        let live = world
            .get_entity_by_id(incoming.get_entity().entity_id)
            .is_some();
        resume_tx.send(()).unwrap();
        (remaining, live)
    });
    assert_eq!(observed, (1, true));
    assert!(world.get_live_block_entity(&pos).is_none());
    assert_eq!(
        pending_record(&chunk, pos)
            .unwrap()
            .get_list("bees")
            .unwrap()
            .len(),
        1
    );
    world.level.shutdown().await;
    Ok(())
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
    let entity = Arc::new(PausedSnapshot {
        value: AtomicI32::new(1),
        captured: captured_tx,
        resume: Mutex::new(None),
    });
    let entities: [Arc<dyn BlockEntity>; 1] = [entity.clone()];
    chunk.set_block_absolute_y(1, 64, 1, Block::CHEST.default_state.id);
    world.add_block_entity(entity.clone());
    // A save and a same-owner registration can each overtake the other.
    let mut observed = Vec::new();
    for (value, register_first, register_second) in
        [(2, false, false), (3, false, true), (4, true, false)]
    {
        let (resume_tx, resume_rx) = mpsc::channel();
        *entity.resume.lock().unwrap() = Some(resume_rx);
        let write = |register: bool| {
            if register {
                world.add_block_entity(entity.clone());
            } else {
                world.write_block_entities_to_chunk(&chunk, &entities);
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(|| write(register_first));
            captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            entity.value.store(value, Relaxed);
            write(register_second);
            resume_tx.send(()).unwrap();
        });
        observed.push(pending_record(&chunk, pos).and_then(|tag| tag.get_int("value")));
    }
    assert_eq!(observed, [Some(2), Some(3), Some(4)]);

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
async fn active_chunks_follow_loads_and_unloads_without_player_movement()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::atomic::Ordering::Relaxed;

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let pos = Vector2::new(0, 0);
    let active = Arc::new(std::iter::once(pos).collect());
    assert!(world.level.loaded_active_chunks(&active).is_empty());

    set_test_ticket(&world, pos, true);
    world.level.get_or_fetch_chunk(pos, |_| ()).await;
    // The chunk can arrive after the world has processed this tick's load events.
    assert_eq!(&*world.level.loaded_active_chunks(&active), &[pos]);
    world.update_active_chunks();
    assert_eq!(&*world.level.loaded_active_chunks(&active), &[pos]);

    set_test_ticket(&world, pos, false);
    world.level.should_unload.store(true, Relaxed);
    world.level.level_channel.notify();
    wait_until(std::time::Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&pos)
    })
    .await?;
    world.update_active_chunks();
    assert!(world.level.loaded_active_chunks(&active).is_empty());
    server.shutdown().await;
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
    let loaded = [pos.chunk_position()];
    world.finish_generated_blocks(world.pending_generation_chunks(loaded));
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
    world.finish_generated_blocks(world.pending_generation_chunks([Vector2::new(1, 1)]));
    let state = PotentSulfurLikeProperties::from_state_id(world.get_block_state_id(&pos));
    assert_eq!(state.potent_sulfur_state, PotentSulfurState::Dormant);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.finish_generated_blocks(world.pending_generation_chunks(loaded));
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
    world.finish_generated_blocks(world.pending_generation_chunks([owner]));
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
    world.finish_generated_blocks(world.pending_generation_chunks([]));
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

#[tokio::test]
async fn hive_cleanup_busy_save_preserves_leash_and_rider() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::block::entities::beehive::BeehiveBlockEntity;
    use crate::entity::{Entity, EntityBase, passive::bee::BeeEntity};
    use pumpkin_data::entity::EntityType;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    load_test_chunk(&world, pos);
    world.set_block_state(
        &pos,
        Block::BEEHIVE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let owner = world.get_live_block_entity(&pos).unwrap();
    let hive = owner.as_any().downcast_ref::<BeehiveBlockEntity>().unwrap();
    let spawn = || {
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::BEE,
        ));
        assert!(world.spawn_entity(bee.clone()));
        bee
    };
    let bee = spawn();
    let holder: Arc<dyn EntityBase> = spawn();
    let rider = spawn();
    let items = || {
        world
            .entities
            .load()
            .iter()
            .filter(|e| e.get_entity().entity_type == &EntityType::ITEM)
            .count()
    };
    assert!(bee.get_entity().attach_leash(&holder));
    assert!(
        bee.get_entity()
            .add_passenger_forced(bee.clone(), rider.clone())
    );
    let save = world.dimension_data_save_lock.lock().await;
    hive.add_occupant(&world, &bee);
    assert_eq!(
        (
            hive.occupant_count(),
            bee.get_entity().is_leashed(),
            bee.has_passenger(rider.as_ref()),
            items()
        ),
        (0, true, true, 0)
    );
    drop(save);
    hive.add_occupant(&world, &bee);
    assert_eq!(
        (
            hive.occupant_count(),
            bee.get_entity().is_leashed(),
            bee.has_passenger(rider.as_ref()),
            items()
        ),
        (1, false, false, 1)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn hive_cleanup_unload_during_admission_counts_bee_once()
-> Result<(), Box<dyn std::error::Error>> {
    use super::natural_spawner::SpawnState;
    use crate::entity::{Entity, EntityBase, passive::bee::BeeEntity};
    use pumpkin_data::entity::EntityType;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let key = pos.chunk_position();
    let bee = BeeEntity::new(Entity::new(
        world.clone(),
        pos.to_centered_f64(),
        &EntityType::BEE,
    ));
    let category = EntityType::BEE.category;
    let chunks = (289 + category.max - 1) / category.max;
    world.refresh_spawn_state(|| SpawnState::new(chunks, &world.entities, &world));
    let state = world.spawn_state.load_full();
    assert!(state.can_spawn_for_category_global(category));
    assert!(world.spawn_entity(bee.clone()));
    assert!(!state.can_spawn_for_category_global(category));
    let finish = world.claim_hive_admission(&bee).unwrap();
    // BlockChange listeners run between admission and the final removal.
    world.remove_entities_in_chunks([key]).await;
    assert!(world.get_entity_by_id(bee.get_entity().entity_id).is_none());
    assert!(state.can_spawn_for_category_global(category));
    // With no spawnable chunks only a negative count permits spawning.
    world.refresh_spawn_state(|| SpawnState::new(0, &world.entities, &world));
    let recounted = world.spawn_state.load_full();
    assert!(!recounted.can_spawn_for_category_global(category));
    finish();
    assert!(!recounted.can_spawn_for_category_global(category));
    world.level.shutdown().await;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChestReadPoint {
    Placed,
    Rebind,
    Analog,
    Watched,
    Lookup,
    Consumption,
    Pair,
    Discovery,
    Registration,
    Source,
    Batch,
    Initial,
    Capture,
    Validation,
    Publication,
    Resume,
}

type DeferredReadHook = Box<dyn FnOnce() + Send>;
thread_local! {
    static CHEST_INTERRUPTION: std::cell::RefCell<Vec<(ChestReadPoint, DeferredReadHook)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn interrupt_chest_read(point: ChestReadPoint) {
    let hook = CHEST_INTERRUPTION.with_borrow_mut(|hooks| {
        if hooks.last().is_some_and(|(next, _)| *next == point) {
            hooks.pop()
        } else {
            None
        }
    });
    if let Some((_, interrupt)) = hook {
        std::thread::spawn(interrupt).join().unwrap();
    }
}

mod template_loot {
    use super::super::block_placer::WorldBlockPlacer;
    use super::ChestReadPoint::{
        Analog, Batch, Capture, Consumption, Discovery, Initial, Lookup, Pair, Placed, Publication,
        Rebind, Registration, Resume, Source, Validation, Watched,
    };
    use super::*;
    use crate::plugin::api::events::{EventPriority, world::loot_generate::LootGenerateEvent};
    use pumpkin_world::generation::structure::template::BlockPlacer;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    fn reset(world: &super::super::World, pos: BlockPos, tagged: bool) {
        let mut placer = WorldBlockPlacer::new(world);
        let state = world.get_block_state(&pos);
        if tagged {
            placer.set_block_with_nbt(&pos.0, state, block_record("minecraft:chest", pos));
        } else {
            placer.place_without_data(&pos.0, state);
        }
        interrupt_chest_read(Placed);
        placer.finalize();
    }

    fn partner_notification(
        world: &Arc<crate::world::World>,
        pos: BlockPos,
    ) -> Arc<crate::world::block_update::updater::ComparatorUpdate> {
        use crate::world::block_update::updater::{ComparatorOwner, ComparatorUpdate};
        ComparatorUpdate::begin(
            world,
            pos,
            pos.east(),
            Block::CHEST.id,
            ComparatorOwner::Present(world.get_live_block_entity(&pos).unwrap()),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn template_keeps_unopened_partner_until_first_roll()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        for (x, tagged) in [
            (8, true),
            (24, false),
            (46, true),
            (62, true),
            (88, true),
            (110, true),
            (142, true),
        ] {
            let pos = BlockPos::new(x, 64, 8);
            let chunk = load_ticking_test_chunk(&world, pos).await;
            pair_reloaded_chest(&world, pos)?;
            let reader = pos.east().east();
            let saved_reader = reader.chunk_position() != pos.chunk_position();
            let chunk = if saved_reader {
                load_ticking_test_chunk(&world, reader).await
            } else {
                chunk
            };
            add_comparator_reader(&world, reader, HorizontalFacing::West);
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
            assert!(tick_comparator(&world, &reader));
            pack_chest_for_read(&world, pos.east());
            let pending = world.get_live_block_entity(&pos.east()).unwrap();
            if saved_reader {
                world.sync_block_entities_to_chunk(&chunk, true);
                assert!(world.get_live_block_entity(&reader).is_none());
                assert_eq!(
                    pending_record(&chunk, reader)
                        .unwrap()
                        .get_int("OutputSignal"),
                    Some(1)
                );
            }
            for _ in 0..2 {
                reset(&world, pos, tagged);
                assert!(pending.has_loot_table());
                assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
            }
            // Hold a partner notification across activation, as during physics dispatch.
            let held = matches!(x, 62 | 88).then(|| partner_notification(&world, pos));
            // Reload after registration, before the first empty roll.
            // At x=62 only the reader reloads. At x=88 both halves reload too.
            if matches!(x, 62 | 88 | 110 | 142) {
                world.sync_block_entities_to_chunk(&chunk, true);
                assert!(world.get_live_block_entity(&reader).is_none());
            }
            if matches!(x, 110 | 142) {
                // A signal lookup can promote the saved reader before activation.
                assert!(world.get_existing_block_entity(&reader).is_some());
            }
            if (saved_reader || x == 88) && x != 142 {
                world.migrate_pending_block_entities(reader.chunk_position());
                assert!(world.get_live_block_entity(&reader).is_some());
            }
            if let Some(update) = held {
                let current = world
                    .comparator_updates
                    .get(&pos.east())
                    .and_then(|entry| entry.upgrade());
                assert_eq!(
                    current.is_some_and(|entry| Arc::ptr_eq(&entry, &update)),
                    x == 62
                );
            }
            let pending = world.get_live_block_entity(&pos.east()).unwrap();
            assert!(pending.has_loot_table());
            assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
            let mut rolls = 0;
            pending.unpack_loot_table_with(&mut |_, _| {
                rolls += 1;
                Vec::new()
            });
            assert_eq!(rolls, 1);
            if x == 142 {
                // The first open can finish before the reader chunk activates.
                world.migrate_pending_block_entities(reader.chunk_position());
            }
            assert_eq!(comparator_batch(&world, &chunk), [reader]);
            assert!(!tick_comparator(&world, &reader));
        }
        server.shutdown().await;
        Ok(())
    }

    fn interrupt_at(point: ChestReadPoint, hook: impl FnOnce() + Send + 'static) {
        CHEST_INTERRUPTION.with_borrow_mut(|hooks| hooks.push((point, Box::new(hook))));
    }

    use crate::block::entities::{barrel::BarrelBlockEntity, comparator::ComparatorBlockEntity};

    struct DetachReader {
        reader: BlockPos,
        barrel: Option<BlockPos>,
        source: Option<Arc<ChunkData>>,
        lateral: bool,
        chunk: Arc<ChunkData>,
        replace: bool,
        expected_rolls: usize,
        rolls: AtomicUsize,
    }

    impl EventRwHandler<LootGenerateEvent> for DetachReader {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            let world =
                server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
            let roll = self.rolls.fetch_add(1, Relaxed) + 1;
            assert!(roll <= self.expected_rolls);
            event.cancelled = true;
            if let Some(barrel) = self.barrel {
                assert!(world.get_live_block_entity(&barrel).is_some());
            }
            if let Some(source) = &self.source {
                let pos = self.reader.east();
                world.sync_block_entities_to_chunk(source, true);
                assert!(world.get_live_block_entity(&pos).is_none());
                if self.replace {
                    let old = world.get_existing_block_entity(&pos).unwrap();
                    assert!(world.replace_block_entity_before_updates(&old, packed_chest(pos)));
                }
            }
            assert!(world.get_live_block_entity(&self.reader).is_some());
            if self.lateral {
                return Box::pin(std::future::ready(()));
            }
            world.sync_block_entities_to_chunk(&self.chunk, true);
            assert!(world.get_live_block_entity(&self.reader).is_none());
            if self.replace && roll == self.expected_rolls {
                let old = world.get_existing_block_entity(&self.reader).unwrap();
                assert!(world.replace_block_entity_before_updates(
                    &old,
                    Arc::new(ComparatorBlockEntity::new(self.reader)),
                ));
                if let Some(barrel) = self.barrel {
                    let old = world.get_existing_block_entity(&barrel).unwrap();
                    assert!(world.replace_block_entity_before_updates(
                        &old,
                        Arc::new(BarrelBlockEntity::new(barrel)),
                    ));
                }
            }
            Box::pin(std::future::ready(()))
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Cleanup {
        Reader,
        Batch,
        Both,
        Lateral,
        Analog,
        Watched,
        Lookup,
        Pair,
        PairReader,
        EmptyPair,
        BlockedPair,
        BlockedRetry,
        TwoRolls,
        Consumption,
    }

    impl Cleanup {
        fn blocked(self) -> bool {
            matches!(self, Self::BlockedPair | Self::BlockedRetry)
        }
        fn empty(self) -> bool {
            self.blocked() || self == Self::EmptyPair
        }
        fn pair(self) -> bool {
            self.empty() || matches!(self, Self::TwoRolls | Self::Pair | Self::PairReader)
        }
        fn lateral(self) -> bool {
            self.pair()
                || matches!(
                    self,
                    Self::Analog | Self::Watched | Self::Lookup | Self::Lateral
                )
        }
        fn interruption(self) -> Option<ChestReadPoint> {
            match self {
                Self::Analog => Some(Analog),
                Self::Watched => Some(Watched),
                Self::Lookup | Self::BlockedPair | Self::BlockedRetry => Some(Lookup),
                Self::Pair | Self::PairReader | Self::EmptyPair => Some(Pair),
                Self::Consumption => Some(Consumption),
                _ => None,
            }
        }
    }

    fn interrupt_reader(
        cleanup: Cleanup,
        world: &Arc<super::super::World>,
        handler: &DetachReader,
        source: &Arc<ChunkData>,
    ) {
        let reader = handler.reader;
        let pos = BlockPos::new(16, 64, 8);
        let chunk = &handler.chunk;
        let replace = handler.replace;
        let both_packed = cleanup == Cleanup::TwoRolls;
        let interruption = cleanup.interruption();
        if let Some(point) = interruption {
            let other = world.clone();
            let reader_chunk = matches!(cleanup, Cleanup::PairReader | Cleanup::BlockedRetry);
            let saved = if reader_chunk {
                chunk.clone()
            } else {
                source.clone()
            };
            interrupt_at(point, move || {
                other.sync_block_entities_to_chunk(&saved, true);
                let detached = point != Consumption && !reader_chunk;
                assert_eq!(other.get_live_block_entity(&pos).is_none(), detached);
                if reader_chunk {
                    assert!(other.get_live_block_entity(&reader).is_none());
                    assert!(other.get_live_block_entity(&pos.west()).is_none());
                }
                if detached && replace {
                    other.get_existing_block_entity(&pos).unwrap();
                }
                if replace {
                    pack_chest_for_read(&other, pos);
                }
            });
        }
        if both_packed {
            let other = world.clone();
            let saved = chunk.clone();
            interrupt_at(Rebind, move || {
                assert!(other.get_live_block_entity(&reader.north()).is_some());
                other.sync_block_entities_to_chunk(&saved, true);
                assert!(other.get_live_block_entity(&reader.north()).is_none());
            });
        }
        if both_packed || cleanup == Cleanup::BlockedRetry {
            let other = world.clone();
            let saved = chunk.clone();
            interrupt_at(Source, move || {
                other.sync_block_entities_to_chunk(&saved, true);
                assert!(other.get_live_block_entity(&reader.north()).is_none());
            });
        }
    }

    fn place_reader(
        cleanup: Cleanup,
        world: &Arc<super::super::World>,
        handler: &DetachReader,
        source: &Arc<ChunkData>,
    ) {
        let reader = handler.reader;
        let pos = BlockPos::new(16, 64, 8);
        let barrel = handler.barrel;
        let lateral = cleanup.lateral();
        let blocked = cleanup.blocked();
        let empty = cleanup.empty();
        let both_packed = cleanup == Cleanup::TwoRolls;
        let mut placer = WorldBlockPlacer::new(world);
        if lateral {
            if blocked {
                world
                    .write_block_state_if(
                        &pos.up(),
                        Block::STONE.default_state.id,
                        BlockFlags::empty(),
                        |_| true,
                    )
                    .unwrap();
            }
            if empty {
                world
                    .get_live_block_entity(&pos)
                    .unwrap()
                    .get_inventory()
                    .unwrap()
                    .set_stack(0, ItemStack::EMPTY.clone());
            } else {
                pack_chest_for_read(world, pos);
            }
            if both_packed {
                pack_chest_for_read(world, pos.west());
            }
            let side = reader.north();
            placer.set_block_with_nbt(
                &side.0,
                Block::BARREL.default_state,
                block_record("minecraft:barrel", side),
            );
        } else {
            let mut tag = block_record("minecraft:chest", pos);
            tag.put_string("LootTable", "minecraft:blocks/dirt".into());
            placer.set_block_with_nbt(&pos.0, world.get_block_state(&pos), tag);
        }
        let mut nbt = block_record("minecraft:comparator", reader);
        nbt.put_int("OutputSignal", 1);
        placer.set_block_with_nbt(&reader.0, world.get_block_state(&reader), nbt);
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));

        interrupt_reader(cleanup, world, handler, source);
        let chunk = handler.chunk.clone();
        if let Some(barrel) = barrel {
            placer.set_block_with_nbt(
                &barrel.0,
                Block::BARREL.default_state,
                block_record("minecraft:barrel", barrel),
            );
            assert!(!world.is_block_tick_scheduled(&barrel.west(), &Block::COMPARATOR));
            let other = world.clone();
            let source = source.clone();
            interrupt_at(Discovery, move || {
                other.sync_block_entities_to_chunk(&source, true);
                assert!(other.get_live_block_entity(&pos).is_none());
                other.sync_block_entities_to_chunk(&chunk, true);
                assert!(other.get_live_block_entity(&barrel).is_none());
                // Leave the reader pending until the direct read captures it.
                assert!(other.get_live_block_entity(&reader).is_none());
                assert!(pending_record(&chunk, reader).is_some());
            });
        }

        placer.finalize();
    }

    fn check_reader(
        cleanup: Cleanup,
        world: &Arc<super::super::World>,
        handler: &DetachReader,
        source: &Arc<ChunkData>,
    ) {
        let reader = handler.reader;
        let pos = BlockPos::new(16, 64, 8);
        let barrel = handler.barrel;
        let expected_rolls = handler.expected_rolls;
        let replace = handler.replace;
        let chunk = &handler.chunk;
        let blocked = cleanup.blocked();
        let both_packed = cleanup == Cleanup::TwoRolls;
        let interruption = cleanup.interruption();
        assert!(CHEST_INTERRUPTION.take().is_empty());
        assert_eq!(
            handler.rolls.load(Relaxed),
            expected_rolls,
            "{cleanup:?} replace={replace}"
        );
        if blocked {
            world
                .write_block_state_if(
                    &pos.up(),
                    Block::AIR.default_state.id,
                    BlockFlags::empty(),
                    |_| true,
                )
                .unwrap();
        }
        if both_packed {
            for (half, saved) in [(pos, source), (pos.west(), chunk)] {
                let current = world.get_existing_block_entity(&half).unwrap();
                assert!(!current.has_loot_table());
                assert!(current.get_inventory().unwrap().is_empty());
                assert!(
                    pending_record(saved, half)
                        .unwrap()
                        .get_string("LootTable")
                        .is_none()
                );
            }
        }
        if handler.source.is_some() || interruption.is_some() {
            let current = world.get_existing_block_entity(&pos).unwrap();
            assert_eq!(current.has_loot_table(), replace);
            assert!(current.get_inventory().unwrap().is_empty());
            assert_eq!(
                pending_record(source, pos)
                    .unwrap()
                    .get_string("LootTable")
                    .is_some(),
                replace
            );
        }
        world.migrate_pending_block_entities(reader.chunk_position());
        for target in std::iter::once(reader).chain(barrel.map(|pos| pos.west())) {
            assert_eq!(
                world.is_block_tick_scheduled(&target, &Block::COMPARATOR),
                !replace,
                "{cleanup:?} replace={replace}"
            );
            if !replace {
                assert!(!tick_comparator(world, &target));
            }
        }
        assert_eq!(
            handler.rolls.load(Relaxed),
            expected_rolls,
            "{cleanup:?} replace={replace}"
        );
    }

    async fn exercise_reader(
        cleanup: Cleanup,
        replace: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pair = cleanup.pair();
        let empty = cleanup.empty();
        let lateral = cleanup.lateral();
        let both_packed = cleanup == Cleanup::TwoRolls;
        let interruption = cleanup.interruption();
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(16, 64, 8);
        let reader = if pair { pos.west().west() } else { pos.west() };
        let source = load_ticking_test_chunk(&world, pos).await;
        let chunk = load_ticking_test_chunk(&world, reader).await;
        if pair {
            pair_reloaded_chest(&world, pos.west())?;
        } else {
            world.set_block_state(&pos, Block::CHEST.default_state.id, BlockFlags::NOTIFY_ALL);
        }
        add_comparator_reader(&world, reader, HorizontalFacing::East);
        world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
        assert!(tick_comparator(&world, &reader));
        let barrel = (cleanup == Cleanup::Batch).then_some(BlockPos::new(8, 64, 8));
        if let Some(barrel) = barrel {
            world.set_block_state(
                &barrel,
                Block::BARREL.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            add_comparator_reader(&world, barrel.west(), HorizontalFacing::East);
            world
                .get_block_entity(&barrel)
                .unwrap()
                .get_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
            assert!(tick_comparator(&world, &barrel.west()));
        }
        let expected_rolls = if both_packed {
            2
        } else {
            usize::from(
                !empty
                    && (!replace
                        || !matches!(interruption, Some(Analog | Watched | Lookup | Pair))),
            )
        };
        let handler = Arc::new(DetachReader {
            expected_rolls,
            reader,
            barrel,
            source: matches!(cleanup, Cleanup::Both | Cleanup::Lateral).then(|| source.clone()),
            lateral: (lateral && !both_packed) || cleanup == Cleanup::Consumption,
            chunk: chunk.clone(),
            replace,
            rolls: AtomicUsize::new(0),
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);

        place_reader(cleanup, &world, &handler, &source);
        check_reader(cleanup, &world, &handler, &source);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn template_loot_roll_follows_only_a_clean_reader_detach()
    -> Result<(), Box<dyn std::error::Error>> {
        for (cleanup, replace) in [
            (Cleanup::Watched, false),
            (Cleanup::Watched, true),
            (Cleanup::Lookup, false),
            (Cleanup::Lookup, true),
            (Cleanup::Analog, false),
            (Cleanup::Analog, true),
            (Cleanup::TwoRolls, false),
            (Cleanup::TwoRolls, true),
            (Cleanup::BlockedRetry, false),
            (Cleanup::BlockedRetry, true),
            (Cleanup::BlockedPair, false),
            (Cleanup::BlockedPair, true),
            (Cleanup::EmptyPair, false),
            (Cleanup::EmptyPair, true),
            (Cleanup::PairReader, false),
            (Cleanup::PairReader, true),
            (Cleanup::Pair, false),
            (Cleanup::Pair, true),
            (Cleanup::Consumption, false),
            (Cleanup::Consumption, true),
            (Cleanup::Reader, false),
            (Cleanup::Reader, true),
            (Cleanup::Batch, false),
            (Cleanup::Batch, true),
            (Cleanup::Both, false),
            (Cleanup::Both, true),
            (Cleanup::Lateral, false),
            (Cleanup::Lateral, true),
        ] {
            exercise_reader(cleanup, replace).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn template_direct_reader_follows_a_clean_barrel_detach()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        for (x, point) in [
            (8, Placed),
            (24, Source),
            (40, Batch),
            (56, Placed),
            (72, Source),
            (88, Source),
        ] {
            let pos = BlockPos::new(x, 64, 8);
            let chunk = load_ticking_test_chunk(&world, pos).await;
            let state = Block::BARREL.default_state;
            world.set_block_state(&pos, state.id, BlockFlags::NOTIFY_ALL);
            let reader = pos.west();
            add_comparator_reader(&world, reader, HorizontalFacing::East);
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
            assert!(tick_comparator(&world, &reader));
            assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
            let replace = x == 88;
            if x >= 72 {
                let other = world.clone();
                let saved = chunk.clone();
                interrupt_at(Rebind, move || {
                    use crate::block::entities::barrel::BarrelBlockEntity;
                    assert!(other.get_live_block_entity(&pos).is_some());
                    other.sync_block_entities_to_chunk(&saved, true);
                    assert!(other.get_live_block_entity(&pos).is_none());
                    if replace {
                        let old = other.get_existing_block_entity(&pos).unwrap();
                        assert!(other.replace_block_entity_before_updates(
                            &old,
                            Arc::new(BarrelBlockEntity::new(pos)),
                        ));
                    }
                });
            }
            let other = world.clone();
            interrupt_at(point, move || {
                other.sync_block_entities_to_chunk(&chunk, true);
                assert!(other.get_live_block_entity(&pos).is_none());
            });
            let mut placer = WorldBlockPlacer::new(&world);
            placer.set_block_with_nbt(&pos.0, state, block_record("minecraft:barrel", pos));
            if x == 56 {
                let mut nbt = block_record("minecraft:comparator", reader);
                nbt.put_int("OutputSignal", 1);
                placer.set_block_with_nbt(&reader.0, world.get_block_state(&reader), nbt);
                assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
            }
            interrupt_chest_read(Placed);
            placer.finalize();
            assert!(CHEST_INTERRUPTION.take().is_empty());
            world.migrate_pending_block_entities(pos.chunk_position());
            assert_eq!(
                world.is_block_tick_scheduled(&reader, &Block::COMPARATOR),
                !replace
            );
            if !replace {
                assert!(!tick_comparator(&world, &reader));
            }
        }
        server.shutdown().await;
        Ok(())
    }

    fn interrupt_deferred_read(
        world: &Arc<super::super::World>,
        chunk: &Arc<ChunkData>,
        pos: BlockPos,
        point: ChestReadPoint,
        replace: bool,
    ) {
        let x = pos.0.x;
        let resume = point == Resume;
        let preparing = matches!(point, Placed | Discovery | Registration);
        let unpublish = x == 296;
        let before_read = preparing || matches!(point, Source | Batch);
        let other_world = world.clone();
        let saved = chunk.clone();
        if resume {
            reset(world, pos, true);
        }
        if unpublish {
            let world = world.clone();
            interrupt_at(Publication, move || assert!(world.level.unloads_held()));
        }
        interrupt_at(point, move || {
            if preparing {
                assert!(other_world.level.unloads_held());
            }
            if unpublish {
                assert!(other_world.level.unloads_held());
                return;
            }
            if replace {
                pack_chest_for_read(&other_world, pos.east());
                if preparing {
                    other_world.sync_block_entities_to_chunk(&saved, true);
                }
            } else {
                other_world.sync_block_entities_to_chunk(&saved, true);
                if !resume && !before_read {
                    other_world.migrate_pending_block_entities(pos.chunk_position());
                    // A replacement in the previous circuit must not cancel this read.
                    pack_chest_for_read(&other_world, BlockPos::new(9, 64, 8));
                }
            }
        });
        if matches!(x, 200 | 216) {
            // Capture the input from a second generation of live owners.
            let world = world.clone();
            let chunk = chunk.clone();
            interrupt_at(Source, move || {
                world.sync_block_entities_to_chunk(&chunk, true);
                world.migrate_pending_block_entities(pos.chunk_position());
            });
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deferred_chest_read_follows_unload_but_not_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        for (x, point, replace) in [
            (8, Publication, true),
            (24, Publication, false),
            (40, Resume, false),
            (56, Validation, false),
            (72, Capture, false),
            (88, Capture, true),
            (104, Initial, false),
            (120, Initial, true),
            (136, Batch, false),
            (152, Batch, true),
            (168, Source, false),
            (184, Source, true),
            (200, Batch, false),
            (216, Batch, true),
            (232, Registration, false),
            (248, Registration, true),
            (264, Discovery, false),
            (280, Discovery, true),
            (296, Source, false),
            (312, Placed, false),
            (328, Placed, true),
        ] {
            let resume = point == Resume;
            let preparing = matches!(point, Placed | Discovery | Registration);
            let unpublish = x == 296;
            let before_read = preparing || matches!(point, Source | Batch);
            let both_readers = before_read || point == Initial;
            let pos = BlockPos::new(x, 64, 8);
            let chunk = load_ticking_test_chunk(&world, pos).await;
            pair_reloaded_chest(&world, pos)?;
            let reader = pos.east().east();
            add_comparator_reader(&world, reader, HorizontalFacing::West);
            let sibling = pos.east().north();
            if both_readers {
                add_comparator_reader(&world, sibling, HorizontalFacing::South);
            }
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
            assert!(tick_comparator(&world, &reader));
            if both_readers {
                assert!(tick_comparator(&world, &sibling));
            }
            pack_chest_for_read(&world, pos.east());
            interrupt_deferred_read(&world, &chunk, pos, point, replace);
            if resume {
                world.restore_chest_reader(reader);
                world.migrate_pending_block_entities(pos.chunk_position());
            } else {
                reset(&world, pos, true);
            }
            assert!(CHEST_INTERRUPTION.take().is_empty());
            if replace && !preparing {
                world.sync_block_entities_to_chunk(&chunk, true);
            }
            if unpublish {
                // The scheduler can now unpublish before invoking the save hook.
                assert!(!world.level.unloads_held());
                world.level.loaded_chunks.remove(&pos.chunk_position());
                assert!(world.get_block_state_id_if_loaded(&pos).is_none());
                world.sync_block_entities_to_chunk(&chunk, true);
                world
                    .level
                    .loaded_chunks
                    .insert(pos.chunk_position(), chunk);
            }
            if replace || before_read {
                world.migrate_pending_block_entities(pos.chunk_position());
            }
            let pending = world.get_live_block_entity(&pos.east()).unwrap();
            assert!(pending.has_loot_table());
            assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
            assert!(!world.is_block_tick_scheduled(&sibling, &Block::COMPARATOR));
            pending.unpack_loot_table_with(&mut |_, _| Vec::new());
            for target in [reader, sibling] {
                assert_eq!(
                    world.is_block_tick_scheduled(&target, &Block::COMPARATOR),
                    !replace && (target == reader || both_readers),
                    "reader {target:?}"
                );
            }
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn template_preserves_perpendicular_loot_until_direct_notification()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        for (x, reverse) in [(8, false), (24, true)] {
            let pos = BlockPos::new(x, 64, 8);
            load_ticking_test_chunk(&world, pos).await;
            pair_reloaded_chest(&world, pos)?;
            let reader = pos.east().east();
            let side = reader.north();
            world.set_block_state(&side, Block::CHEST.default_state.id, BlockFlags::NOTIFY_ALL);
            add_comparator_reader(&world, reader, HorizontalFacing::North);
            pack_chest_for_read(&world, side);
            let pending = world.get_live_block_entity(&side).unwrap();
            reset(&world, pos, true);
            assert!(pending.has_loot_table());
            let mut placer = WorldBlockPlacer::new(&world);
            let mut cells = [pos, pos.east()];
            if reverse {
                cells.reverse();
            }
            for cell in cells {
                placer.set_block_with_nbt(
                    &cell.0,
                    world.get_block_state(&cell),
                    block_record("minecraft:chest", cell),
                );
            }
            placer.finalize();
            assert!(!pending.has_loot_table());
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn template_waits_for_slots_after_key_extraction()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        load_ticking_test_chunk(&world, pos).await;
        pair_reloaded_chest(&world, pos)?;
        let reader = pos.east().east();
        add_comparator_reader(&world, reader, HorizontalFacing::West);
        world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
        assert!(tick_comparator(&world, &reader));
        pack_chest_for_read(&world, pos.east());
        let pending = world.get_live_block_entity(&pos.east()).unwrap();
        let mut generated = false;
        pending.unpack_loot_table_with(&mut |_, _| {
            generated = true;
            assert!(!pending.has_loot_table());
            replace_during_loot(true, || reset(&world, pos, true));
            assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
            vec![ItemStack::new(64, &Item::DIAMOND)]
        });
        assert!(generated);
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        assert!(tick_comparator(&world, &reader));
        server.shutdown().await;
        Ok(())
    }

    struct ResetPartner {
        pos: BlockPos,
        concurrent: bool,
        rolls: AtomicUsize,
    }
    impl EventRwHandler<LootGenerateEvent> for ResetPartner {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            event.cancelled = true;
            if self.rolls.fetch_add(1, Relaxed) == 0 {
                let world =
                    server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                replace_during_loot(self.concurrent, || reset(&world, self.pos.east(), false));
            }
            Box::pin(std::future::ready(()))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn template_nested_reset_keeps_direct_readers() -> Result<(), Box<dyn std::error::Error>>
    {
        for concurrent in [false, true] {
            let folder = tempfile::tempdir()?;
            let server = crate::entity::ai::test_support::server(&folder).await?;
            let world =
                server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
            let pos = BlockPos::new(8, 64, 8);
            let chunk = load_ticking_test_chunk(&world, pos).await;
            pair_reloaded_chest(&world, pos)?;
            let reader = pos.west();
            add_comparator_reader(&world, reader, HorizontalFacing::East);
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
            assert!(tick_comparator(&world, &reader));
            let handler = Arc::new(ResetPartner {
                pos,
                concurrent,
                rolls: AtomicUsize::new(0),
            });
            server
                .plugin_manager
                .register_blocking(handler.clone(), EventPriority::Normal, None);
            let mut placer = WorldBlockPlacer::new(&world);
            let mut tag = block_record("minecraft:chest", pos);
            tag.put_string("LootTable", "minecraft:blocks/dirt".into());
            placer.set_block_with_nbt(&pos.0, world.get_block_state(&pos), tag);
            placer.finalize();
            assert_eq!(handler.rolls.load(Relaxed), 1);
            assert_eq!(comparator_batch(&world, &chunk), [reader]);
            assert!(!tick_comparator(&world, &reader));
            server.shutdown().await;
        }
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nested_template_does_not_run_the_next_direct_reader_inside_the_first_event()
    -> Result<(), Box<dyn std::error::Error>> {
        struct ResetOnce(BlockPos, AtomicUsize);
        impl EventRwHandler<LootGenerateEvent> for ResetOnce {
            fn handle<'a>(
                &'a self,
                server: &'a Arc<Server>,
                event: &'a mut LootGenerateEvent,
            ) -> BoxFuture<'a, ()> {
                event.cancelled = true;
                if self.1.fetch_add(1, Relaxed) == 0 {
                    let world = server
                        .get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                    reset(&world, self.0.east(), false);
                    assert_eq!(self.1.load(Relaxed), 1);
                }
                Box::pin(std::future::ready(()))
            }
        }
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        load_ticking_test_chunk(&world, pos).await;
        pair_reloaded_chest(&world, pos)?;
        let sides = [
            (pos.north(), pos.north().north(), HorizontalFacing::North),
            (pos.south(), pos.south().south(), HorizontalFacing::South),
        ];
        for (reader, side, facing) in sides {
            world.set_block_state(&side, Block::CHEST.default_state.id, BlockFlags::NOTIFY_ALL);
            add_comparator_reader(&world, reader, facing);
        }
        for (_, side, _) in sides {
            pack_chest_for_read(&world, side);
        }
        let handler = Arc::new(ResetOnce(pos, AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        reset(&world, pos, true);
        assert_eq!(handler.1.load(Relaxed), 2);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn template_roll_cannot_refresh_a_replacement_chest()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        load_ticking_test_chunk(&world, pos).await;
        pair_reloaded_chest(&world, pos)?;
        let reader = pos.east().east();
        add_comparator_reader(&world, reader, HorizontalFacing::West);
        pack_chest_for_read(&world, pos.east());
        let old = world.get_live_block_entity(&pos.east()).unwrap();
        reset(&world, pos, true);
        assert!(old.has_loot_table());
        pack_chest_for_read(&world, pos.east());
        let replacement = world.get_live_block_entity(&pos.east()).unwrap();
        old.unpack_loot_table_with(&mut |_, _| Vec::new());
        assert!(!old.has_loot_table());
        assert!(replacement.has_loot_table());
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        server.shutdown().await;
        Ok(())
    }
}
