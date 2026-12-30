mod late_peaceful_tests;
mod tnt_bench;

#[tokio::test]
async fn shutdown_reports_save_and_storage_failures_together()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let data = pumpkin_world::world_info::data_files::minecraft_data_dir(
        &world.level.level_folder.dim_folder,
    );
    std::fs::create_dir_all(data.join("raids.dat"))?;

    let pos = Vector2::new(0, 0);
    unsupported_entity_file(&world, pos)?;
    world
        .level
        .write_chunks(vec![(pos, Arc::new(terrain_with_pending_spawns()))])
        .await;
    let error = world.shutdown().await.unwrap_err();
    assert!(error.contains("Failed to save raids"), "{error}");
    assert!(
        error.contains("Failed to save generated entities"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn region_handler_rejects_shutdown_before_waiting_for_its_tick()
-> Result<(), Box<dyn std::error::Error>> {
    use futures::FutureExt;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = Vector2::new(0, 0);
    world
        .level
        .insert_loaded_chunk(pos, ChunkData::empty_sync(0, 0));
    world.level.maintain_regions().await?;
    let regions = world.level.regions();
    let route = regions.region_at(pos).ok_or("missing test region")?;
    let session = regions.owner(route)?.begin(route).await?;
    let tick = world.regional_ticks.lock().await;
    let error = session
        .context()
        .scope(world.shutdown())
        .now_or_never()
        .ok_or("shutdown waited for the current tick")?
        .unwrap_err();
    assert!(error.contains("active operation"), "{error}");
    assert!(!tick.closed);
    drop(tick);
    drop(session);
    world.shutdown().await?;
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
    world.drain_pending_portal_teleports().await?;
    assert_eq!(entity.pos.load(), exit.to_f64());

    cow.teleport(entry.to_f64(), None, None, world.clone());
    enter(cow.as_ref());
    wait_for_exit().await?;
    entity.invalidate_pending_teleports();
    world.drain_pending_portal_teleports().await?;
    assert_eq!(entity.pos.load(), entry.to_f64());
    assert!(
        entity
            .portal_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
    );

    enter(cow.as_ref());
    wait_for_exit().await?;
    let other = entry.add(0, 0, 5).to_f64();
    cow.teleport(other, None, None, world.clone());
    world.drain_pending_portal_teleports().await?;
    assert_eq!(entity.pos.load(), other);

    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Gateway")?;
    player.get_entity().set_pos(entry.to_f64());
    enter(player.as_ref());
    wait_for_exit().await?;
    player.request_teleport(other, 0.0, 0.0);
    world.drain_pending_portal_teleports().await?;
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
    world.drain_pending_portal_teleports().await?;
    assert_eq!(pearl.get_entity().pos.load(), entry.to_f64());
    world.pending_portal_teleports.push(latest);
    world.drain_pending_portal_teleports().await?;
    assert_eq!(pearl.get_entity().pos.load(), exit.to_f64());
    Ok(())
}

use crate::test_support::TestServer;
use pumpkin_data::{
    Block,
    block_properties::{ChestLikeProperties, ChestType, HorizontalFacing},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::chunk::io::Dirtiable;
use uuid::Uuid;

use super::{
    NaturalSpawnChunkCache, bedrock_block_breaking_rate, bedrock_chest_block_actor,
    merge_entity_records, natural_spawn_chunk_count, spawn_list_for_tick,
};

use crate::{
    plugin::{BoxFuture, EventRwHandler, server::packet::PacketSentEvent},
    server::Server,
};
use pumpkin_data::{packet::clientbound::play::SOUND, sound::Sound};
use pumpkin_protocol::ser::NetworkReadExt;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn a_player_portal_keeps_the_exit_loaded_during_admission()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        entity::{EntityBase, ai::test_support},
        plugin::{EventPriority, player::player_change_world::PlayerChangeWorldEvent},
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::chunk::ChunkData;
    use std::time::Duration;
    use tokio::sync::Notify;

    #[derive(Default)]
    struct Admission {
        started: Notify,
        resume: Notify,
    }
    impl EventRwHandler<PlayerChangeWorldEvent> for Admission {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerChangeWorldEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                self.started.notify_one();
                self.resume.notified().await;
                event.cancelled = true;
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let destination = server.create_world("exit".into(), Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &source, "Traveler")?;
    let admission = Arc::new(Admission::default());
    server
        .plugin_manager
        .register_blocking(admission.clone(), EventPriority::Normal, None);
    let exit = BlockPos::new(520, 64, 8);
    let chunk = exit.chunk_position();
    destination
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    source.maintain_regions().await?;
    source
        .queue_portal_teleport(
            player.entity_id(),
            player.get_entity().invalidate_pending_teleports(),
            super::TeleportCause::NetherPortal,
            super::portal::PortalDestination::Ready(super::portal::TeleportTransition::absolute(
                destination.clone(),
                exit.to_f64(),
                None,
                None,
            )),
        )
        .await;
    source.drain_pending_portal_teleports().await?;
    tokio::time::timeout(Duration::from_secs(5), admission.started.notified()).await?;
    assert!(destination.level.is_chunk_retained(&chunk));
    admission.resume.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        while destination.level.is_chunk_retained(&chunk) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(Arc::ptr_eq(&player.world(), &source));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_regional_transfer_changes_rosters_before_waiting_for_a_save()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::chunk::ChunkData;
    use std::time::Duration;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let destination = server.create_world("arena".into(), Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &source, "Transfer")?;
    let id = player.gameprofile.id;
    let pos = BlockPos::new(2, 64, 2);
    let chunk = pos.chunk_position();
    let mut watched = player.watched_section.load();
    watched.view_distance = std::num::NonZeroU8::new(2).ok_or("view distance")?;
    player.watched_section.store(watched);
    source.level.mark_chunks_as_newly_watched(&[chunk]);
    destination
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let save = source.dimension_data_save_lock.lock().await;
    tokio::time::timeout(
        Duration::from_secs(5),
        player.teleport_world(destination.clone(), pos.to_f64(), None, None),
    )
    .await?;
    assert!(!source.level.is_chunk_watched(&chunk));
    assert!(source.get_player_by_uuid(id).is_none());
    assert!(
        destination
            .get_player_by_uuid(id)
            .is_some_and(|p| Arc::ptr_eq(&p, &player))
    );
    drop(save);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mount_retry_does_not_follow_a_reconnecting_player()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::{GameMode, math::vector3::Vector3};

    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector3::new(0.5, 64.0, 0.5);
    let boat = from_type(&EntityType::OAK_BOAT, pos, &world, Uuid::new_v4());
    assert!(world.add_entity_silent(boat.clone()));
    let join = || {
        server.spawn_simulated_player_with_persistence(
            &world,
            "Rider",
            pos,
            GameMode::Survival,
            true,
        )
    };
    let previous = join().await?;
    world.queue_pending_mount(
        crate::entity::TransferredSeat::capture(boat.get_entity(), Arc::default()),
        previous.player(),
        previous.player().position_teleport_generation(),
        previous.player().get_entity().passenger_revision(),
        super::TeleportCause::Command,
    );
    world
        .remove_player(previous.player(), false)
        .await
        .ok_or("missing rider")?;
    let current = join().await?;
    assert_eq!(
        previous.player().gameprofile.id,
        current.player().gameprofile.id
    );
    world.maintain_regions().await?;
    world.drain_pending_portal_teleports().await?;
    assert!(!current.player().get_entity().has_vehicle());

    world.queue_pending_mount(
        crate::entity::TransferredSeat::capture(boat.get_entity(), Arc::default()),
        current.player(),
        current.player().position_teleport_generation(),
        current.player().get_entity().passenger_revision(),
        super::TeleportCause::Command,
    );
    world.drain_pending_portal_teleports().await?;
    assert!(current.player().get_entity().has_vehicle());
    Ok(())
}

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
        server.tick().await?;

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
async fn passenger_tick_preserves_motion_created_during_gameplay()
-> super::vehicle_tests::TestResult {
    use super::vehicle_tests::{CENTER, vehicle_world};
    use crate::entity::{Entity, EntityBase, living::LivingEntity, ride_tick_riders};
    use pumpkin_data::entity::EntityType;
    use std::sync::atomic::Ordering::Relaxed;

    struct Rider(Entity);
    impl EntityBase for Rider {
        fn get_entity(&self) -> &Entity {
            &self.0
        }
        fn get_living_entity(&self) -> Option<&LivingEntity> {
            None
        }
        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }

        fn tick(&self, _: &dyn EntityBase, _: &Server) {
            assert_eq!(self.0.velocity.load(), Vector3::default());
            self.0.velocity.store(Vector3::new(0.25, 0.5, 0.0));
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let boat = Arc::new(Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT));
    let rider = Arc::new(Rider(Entity::new(world.clone(), CENTER, &EntityType::PIG)));
    boat.add_passenger_silently(boat.clone(), rider.clone());
    let ticking = std::iter::once(rider.0.entity_id).collect();
    for ordered in [true, false] {
        rider.0.velocity.store(Vector3::new(2.0, 1.0, 3.0));
        if ordered {
            super::tick_passengers(boat.as_ref(), &ticking, &server, None)?;
        } else {
            // Island workers tick entities before the passenger placement pass.
            super::tick_entity(rider.as_ref(), &server);
            ride_tick_riders(boat.as_ref());
        }
        assert_eq!(rider.0.velocity.load(), Vector3::new(0.25, 0.5, 0.0));
    }
    assert_eq!(rider.0.tick_count.load(Relaxed), 2);
    world.level.shutdown().await;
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
    // A player is not a serializable vehicle. Build the plugin-supplied link
    // directly to exercise ticking without bypassing admission in gameplay.
    assert!(
        !player
            .get_entity()
            .add_passenger_forced(player_vehicle.clone(), passenger.clone())
    );
    player
        .get_entity()
        .passengers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(passenger.clone());
    passenger
        .get_entity()
        .set_vehicle(Some(Arc::downgrade(&player_vehicle)));

    server.tick().await?;
    assert_eq!(passenger.get_entity().tick_count.load(Relaxed), 1);

    let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
    assert!(world.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player_vehicle)
    );
    server.tick().await?;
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
    let entities = Arc::new(entities);
    let tickable: Vec<_> = entities
        .iter()
        .enumerate()
        .map(|(i, e)| (i, e.get_entity().chunk_pos.load()))
        .collect();
    let config = EntityIslandsConfig::default();
    let unrelated = PluginManager::new(Vec::new());
    unrelated.register_blocking::<BlockPhysicsEvent, _>(
        Arc::new(Listener),
        EventPriority::Normal,
        None,
    );
    let plan = world
        .plan_entity_islands(
            &unrelated,
            &config,
            &[],
            &entities,
            &tickable,
            &world.island_schedule,
        )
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
            .plan_entity_islands(
                &relevant,
                &config,
                &[],
                &entities,
                &tickable,
                &world.island_schedule
            )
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
    let entities = Arc::new(entities);
    let tickable: Vec<_> = entities[..16]
        .iter()
        .enumerate()
        .map(|(i, e)| (i, e.get_entity().chunk_pos.load()))
        .collect();
    let config = EntityIslandsConfig {
        unaudited_reach: 0.0,
        ..EntityIslandsConfig::default()
    };
    let plugins = PluginManager::new(Vec::new());
    let joined = || -> Result<bool, &'static str> {
        let plan = world
            .plan_entity_islands(
                &plugins,
                &config,
                &[],
                &entities,
                &tickable,
                &world.island_schedule,
            )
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
        .write_block_state_if(&pos, copper, |_| true)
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
        .write_block_state_if(&position, chest, |_| true)
        .ok_or("missing fixture chunk")?;
    assert_eq!(replaced.previous, heart);
    assert!(!world.block_entities.contains_key(&chunk_pos));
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
        .write_block_state_if(&pos, furnace, |_| true)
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
        .write_block_state_if(&pos, furnace, |_| true)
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
        .write_block_state_if(&pos, air, |_| true)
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

    let active = super::TickingChunks::default();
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
    let active = super::TickingChunks {
        area: active,
        deferred: None,
    };
    assert!(world.block_entities_to_tick(&active).is_empty());
    wait_for_entities(&world, head.chunk_position()).await?;
    assert!(world.block_entities_to_tick(&active).is_empty());
    world.level.get_tick_data(
        &mut pumpkin_world::level::TickData::default(),
        &active.area.iter().copied().collect(),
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
    let mut changes = world.collect_active_chunk_changes();
    world
        .activate_chunks(
            &mut changes,
            &pumpkin_world::region::DeferredRegions::default(),
        )
        .await?;
    world.apply_active_chunk_changes(changes);

    let active = world
        .active_chunks
        .read()
        .map_err(|_| "active chunks")?
        .clone();
    assert!(!active.contains(&pos.chunk_position()));
    let active = super::TickingChunks {
        area: active,
        deferred: None,
    };
    assert!(world.block_entities_to_tick(&active).is_empty());
    wait_for_entities(&world, pos.chunk_position()).await?;
    assert!(world.block_entities_to_tick(&active).is_empty());
    world.level.get_tick_data(
        &mut pumpkin_world::level::TickData::default(),
        &active.area.iter().copied().collect(),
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
    world.add_block_entity(Arc::new(moving));

    // The chunk unloads while the final state is worked out.
    assert!(
        !world.finish_moving_block(&pos, BlockFlags::NOTIFY_ALL, || {
            world.level.loaded_chunks.remove(&chunk_pos);
            stone.id
        })
    );
    world.sync_block_entities_to_chunk(&chunk, true);
    assert!(world.moving_blocks.is_empty());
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

#[tokio::test]
async fn water_current_reaches_across_a_drop_until_flow_is_blocked()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let source = BlockPos::new(8, 64, 8);
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    chunk.set_block_absolute_y(9, 63, 8, Block::WATER.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(source.chunk_position(), chunk);

    let (water, state) = world.get_fluid_and_fluid_state(&source);
    assert_eq!(
        world.get_fluid_velocity(source, water, &state),
        Vector3::new(1.0, 0.0, 0.0)
    );

    for obstruction in [&Block::STONE, &Block::LAVA] {
        world
            .level
            .loaded_chunks
            .get(&source.chunk_position())
            .ok_or("water current test chunk is missing")?
            .set_block_absolute_y(9, 64, 8, obstruction.default_state.id);
        assert_eq!(
            world.get_fluid_velocity(source, water, &state),
            Vector3::default()
        );
    }
    world.level.shutdown().await;
    Ok(())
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
        world.snapshot_entities(true, false, &[]).await?;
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

pub(super) fn cow_for_save_test(
    world: &Arc<super::World>,
    x: f64,
) -> Arc<dyn crate::entity::EntityBase> {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generated_passenger_waits_for_chest_boat_cargo() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, vehicle::boat::BoatEntity,
    };
    use pumpkin_data::{entity::EntityType, item::Item, item_stack::ItemStack};
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::level::EntityMove;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let rider = cow_for_save_test(&world, 0.5);
    let source = rider.get_entity().chunk_pos.load();
    let chunk = world.level.load_entity_chunk(source).await?;
    world.activate_entity_chunk(&chunk);
    world.spawn_entity_non_save(rider.clone());
    world.record_generated_entities(&chunk, 1, std::slice::from_ref(&rider));
    let target = Vector3::new(528.5, 64.0, 0.5);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        target,
        &EntityType::OAK_CHEST_BOAT,
    )));
    let destination = boat.get_entity().chunk_pos.load();
    world.spawn_entity_non_save(boat.clone());
    rider.get_entity().set_pos(target);
    boat.get_entity()
        .add_passenger_silently(boat.clone(), rider.clone());
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    cargo.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
    let arrival = world.level.load_entity_chunk(destination).await?;
    let id = rider.get_entity().entity_uuid;
    assert!(cargo.update_stack(0, &mut |_| {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(world.remove_entities_in_chunks([source]));
        });
        true
    }));
    assert!(EntityMove::contains(&chunk.data.lock().unwrap()[0], id));
    assert!(arrival.data.lock().unwrap().is_empty());
    drop(cargo);
    world.remove_entities_in_chunks([source]).await;
    assert!(chunk.data.lock().unwrap().is_empty());
    let reopened = test_world(&folder);
    let saved = reopened.level.load_entity_chunk(destination).await?;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    let restored = loaded
        .iter()
        .find(|e| e.get_entity().entity_uuid == boat.get_entity().entity_uuid)
        .ok_or("missing boat")?;
    let chest = restored
        .get_container_inventory()
        .ok_or("missing restored cargo")?;
    assert_eq!(chest.get_stack(0).item, &Item::DIAMOND);
    assert_eq!(chest.get_stack(0).item_count, 3);
    assert!(loaded.iter().any(|e| e.get_entity().entity_uuid == id));
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_mob_crossing_after_capture_is_saved_only_at_destination()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    for round_trip in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let cow = cow_for_save_test(&world, 0.5);
        let source = cow.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(source).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(cow.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&cow));
        let destination_pos = Vector3::new(528.5, 64.0, 0.5);
        let transient = pumpkin_util::math::vector2::Vector2::new(66, 0);
        if round_trip {
            cow.get_entity().set_pos(destination_pos);
            let moving = cow.clone();
            *world.before_entity_capture.lock().unwrap() = Some(Box::new(move || {
                moving.get_entity().set_pos(Vector3::new(1056.5, 64.0, 0.5));
                assert_eq!(moving.get_entity().chunk_pos.load(), transient);
            }));
        }
        let moving = cow.clone();
        *world.after_entity_capture.lock().unwrap() = Some(Box::new(move || {
            moving.get_entity().set_pos(destination_pos);
        }));
        world.snapshot_entities(true, false, &[]).await?;
        let destination = cow.get_entity().chunk_pos.load();
        assert_ne!(source, destination);
        let reopened = test_world(&folder);
        let original = reopened.level.load_entity_chunk(source).await?;
        assert!(original.data.lock().unwrap().is_empty());
        if round_trip {
            let intermediate = reopened.level.load_entity_chunk(transient).await?;
            assert!(intermediate.data.lock().unwrap().is_empty());
        }
        let arrival = reopened.level.load_entity_chunk(destination).await?;
        let loaded = reopened
            .activate_entity_chunk(&arrival)
            .ok_or("already active")?;
        assert!(
            matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == cow.get_entity().entity_uuid)
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn partial_snapshot_retries_a_generated_mob_missing_during_capture()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cow = cow_for_save_test(&world, 0.5);
    let origin = cow.get_entity().pos.load();
    let source = cow.get_entity().chunk_pos.load();
    let chunk = world.level.load_entity_chunk(source).await?;
    world.activate_entity_chunk(&chunk);
    world.spawn_entity_non_save(cow.clone());
    world.record_generated_entities(&chunk, 1, std::slice::from_ref(&cow));
    let moving = cow.clone();
    *world.before_entity_capture.lock().unwrap() = Some(Box::new(move || {
        moving.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
        assert_ne!(moving.get_entity().chunk_pos.load(), source);
    }));
    let returning = cow.clone();
    *world.after_entity_capture.lock().unwrap() = Some(Box::new(move || {
        returning.get_entity().set_pos(origin);
    }));
    world.snapshot_entities(false, false, &[source]).await?;
    world.level.save_chunk_snapshot(&[source]).await?;
    let reopened = test_world(&folder);
    let saved = reopened.level.load_entity_chunk(source).await?;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    assert!(
        matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == cow.get_entity().entity_uuid)
    );
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn partial_checkpoint_cannot_replace_a_new_arrival_with_an_empty_vehicle()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    for destination_first in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 0.5);
        let rider = cow_for_save_test(&world, 1056.5);
        let destination = vehicle.get_entity().chunk_pos.load();
        let origin = rider.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(destination).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(vehicle.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&vehicle));
        world.spawn_entity_non_save(rider.clone());
        world.snapshot_entities(true, false, &[]).await?;
        let original = world.level.load_entity_chunk(origin).await?;
        let rider_id = rider.get_entity().entity_uuid;
        assert_eq!(
            original.data.lock().unwrap()[0].get_uuid("UUID"),
            Some(rider_id)
        );

        let mount = vehicle.clone();
        let passenger = rider.clone();
        *world.after_entity_capture.lock().unwrap() = Some(Box::new(move || {
            passenger
                .get_entity()
                .set_pos(mount.get_entity().pos.load());
            mount
                .get_entity()
                .add_passenger_silently(mount.clone(), passenger);
        }));
        world
            .snapshot_entities(false, false, &[destination])
            .await?;
        world.level.save_chunk_snapshot(&[destination]).await?;

        let reopened = test_world(&folder);
        if destination_first {
            reopened.level.load_entity_chunk(destination).await?;
        }
        let source = reopened.level.load_entity_chunk(origin).await?;
        assert!(source.data.lock().unwrap().is_empty());
        let target = reopened.level.load_entity_chunk(destination).await?;
        let loaded = reopened
            .activate_entity_chunk(&target)
            .ok_or("already active")?;
        assert_eq!(loaded.len(), 2);
        let restored = reopened
            .get_entity_by_uuid(rider_id)
            .ok_or("missing rider")?;
        assert_eq!(
            restored
                .get_entity()
                .get_vehicle()
                .map(|root| root.get_entity().entity_uuid),
            Some(vehicle.get_entity().entity_uuid)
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
async fn activation_retries_busy_riders_and_unlinks_duplicate_instances()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_nbt::compound::NbtCompound;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let vehicle = cow_for_save_test(&world, 8.5);
    let rider = cow_for_save_test(&world, 8.5);
    let child = cow_for_save_test(&world, 8.5);
    vehicle
        .get_entity()
        .add_passenger_silently(vehicle.clone(), rider.clone());
    rider
        .get_entity()
        .add_passenger_silently(rider.clone(), child.clone());
    let pos = vehicle.get_entity().chunk_pos.load();
    let chunk = world.level.load_entity_chunk(pos).await?;
    let mut record = NbtCompound::new();
    vehicle.write_nbt(&mut record);
    chunk.data.lock().unwrap().push(record);
    let id = rider.get_entity().entity_uuid;
    {
        let _busy = world
            .try_claim_entity_uuid(id)
            .ok_or("missing reservation")?;
        assert!(world.activate_entity_chunk(&chunk).is_none());
        assert!(world.entities.load().is_empty());
    }
    rider.get_entity().unlink_rejected_load();
    assert!(world.add_entity_silent(rider.clone()));
    let accepted = world
        .activate_entity_chunk(&chunk)
        .ok_or("activation failed")?;
    assert_eq!(accepted.len(), 2);
    assert!(
        accepted
            .iter()
            .all(|member| !member.get_entity().has_vehicle()
                && !member.get_entity().has_passengers())
    );
    assert!(std::sync::Arc::ptr_eq(
        &world.get_entity_by_uuid(id).ok_or("missing rider")?,
        &rider
    ));
    world.snapshot_entities(true, false, &[]).await?;
    world.remove_entities_in_chunks([pos]).await;
    assert!(world.entities.load().is_empty());
    let reopened = test_world(&folder);
    let saved = reopened.level.load_entity_chunk(pos).await?;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("reload failed")?;
    assert_eq!(loaded.len(), 3);
    for expected in [vehicle, rider, child] {
        let entity = reopened
            .get_entity_by_uuid(expected.get_entity().entity_uuid)
            .ok_or("missing member")?;
        assert!(!entity.get_entity().has_vehicle() && !entity.get_entity().has_passengers());
    }
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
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
async fn reloaded_vehicle_survives_source_unload_before_the_next_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    for (mounted_at_save, dismount) in [(true, false), (true, true), (false, false)] {
        let folder = tempfile::tempdir()?;
        let initial = test_world(&folder);
        let vehicle = cow_for_save_test(&initial, 0.5);
        let rider = cow_for_save_test(&initial, 0.5);
        let source = vehicle.get_entity().chunk_pos.load();
        let vehicle_id = vehicle.get_entity().entity_uuid;
        let rider_id = rider.get_entity().entity_uuid;
        initial.spawn_entity_non_save(vehicle.clone());
        initial.spawn_entity_non_save(rider.clone());
        if mounted_at_save {
            vehicle
                .get_entity()
                .add_passenger_silently(vehicle.clone(), rider);
        }
        initial.snapshot_entities(true, false, &[]).await?;
        initial.level.shutdown().await;

        let world = test_world(&folder);
        let chunk = world.level.load_entity_chunk(source).await?;
        world
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let vehicle = world
            .get_entity_by_uuid(vehicle_id)
            .ok_or("missing vehicle")?;
        let rider = world.get_entity_by_uuid(rider_id).ok_or("missing rider")?;
        if !mounted_at_save {
            assert!(!rider.get_entity().has_vehicle());
            vehicle
                .get_entity()
                .add_passenger_silently(vehicle.clone(), rider.clone());
        }
        assert!(rider.get_entity().has_vehicle());
        let target = Vector3::new(528.5, 64.0, 0.5);
        if dismount {
            vehicle
                .get_entity()
                .remove_passenger_sync(rider.get_entity().entity_id);
        } else {
            vehicle.get_entity().set_pos(target);
        }
        rider.get_entity().set_pos(target);
        let destination = rider.get_entity().chunk_pos.load();
        world
            .activate_entity_chunk(&world.level.load_entity_chunk(destination).await?)
            .ok_or("destination already active")?;
        world.remove_entities_in_chunks([source]).await;
        world.level.sync_entity_chunks(&[(source, chunk)]).await?;

        // Flush only the source. A later snapshot could hide a missing transfer.
        for order in [[source, destination], [destination, source]] {
            let reopened = test_world(&folder);
            for pos in order {
                let saved = reopened.level.load_entity_chunk(pos).await?;
                let expected = if dismount {
                    1
                } else if pos == source {
                    0
                } else {
                    2
                };
                assert_eq!(saved.data.lock().unwrap().len(), usize::from(expected > 0));
                let loaded = reopened
                    .activate_entity_chunk(&saved)
                    .ok_or("already active")?;
                assert_eq!(loaded.len(), expected);
            }
            let root = reopened
                .get_entity_by_uuid(vehicle_id)
                .ok_or("lost vehicle")?;
            let passenger = reopened.get_entity_by_uuid(rider_id).ok_or("lost rider")?;
            assert_eq!(
                root.get_entity().chunk_pos.load(),
                if dismount { source } else { destination }
            );
            assert_eq!(passenger.get_entity().chunk_pos.load(), destination);
            assert_eq!(passenger.get_entity().has_vehicle(), !dismount);
            reopened.level.shutdown().await;
        }
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn dormant_vehicle_does_not_restore_a_discarded_ordinary_rider()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let vehicle = cow_for_save_test(&world, 0.5);
    let rider = cow_for_save_test(&world, 0.5);
    let pos = vehicle.get_entity().chunk_pos.load();
    world.spawn_entity_non_save(vehicle.clone());
    world.spawn_entity_non_save(rider.clone());
    vehicle
        .get_entity()
        .add_passenger_silently(vehicle.clone(), rider.clone());
    world.snapshot_entities(true, false, &[]).await?;
    let chunk = world.level.load_entity_chunk(pos).await?;
    assert!(pumpkin_world::level::EntityMove::contains(
        &chunk.data.lock().unwrap()[0],
        rider.get_entity().entity_uuid,
    ));
    vehicle
        .get_entity()
        .remove_passenger_sync(rider.get_entity().entity_id);
    world.remove_entity(rider.as_ref());
    world.snapshot_entities(true, false, &[]).await?;
    let reopened = test_world(&folder);
    let saved = reopened.level.load_entity_chunk(pos).await?;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    assert!(
        matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == vehicle.get_entity().entity_uuid)
    );
    reopened.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn recovery_moves_the_ordinary_vehicle_with_its_generated_rider()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::level::EntityMove;

    for (saved_separately, vehicle_x, destination_first) in [
        (false, 0.5, false),
        (true, 0.5, false),
        (true, 1056.5, false),
        (true, 1056.5, true),
    ] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, vehicle_x);
        let rider = cow_for_save_test(&world, 0.5);
        let origin = rider.get_entity().chunk_pos.load();
        let vehicle_origin = vehicle.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(origin).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(rider.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&rider));
        world.spawn_entity_non_save(vehicle.clone());
        let rider_id = rider.get_entity().entity_uuid;
        let vehicle_id = vehicle.get_entity().entity_uuid;
        if saved_separately {
            world.snapshot_entities(true, false, &[]).await?;
            for (pos, id) in [(origin, rider_id), (vehicle_origin, vehicle_id)] {
                let saved = world.level.load_entity_chunk(pos).await?;
                assert!(
                    saved
                        .data
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|record| record.get_uuid("UUID") == Some(id))
                );
            }
        }
        vehicle.get_entity().set_pos(rider.get_entity().pos.load());
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), rider.clone());
        if !saved_separately {
            world.snapshot_entities(true, false, &[]).await?;
            let records = chunk.data.lock().unwrap().clone();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].get_uuid("UUID"), Some(vehicle_id));
            assert!(EntityMove::contains(&records[0], rider_id));
        }
        for entity in [&vehicle, &rider] {
            entity.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
        }
        let destination = vehicle.get_entity().chunk_pos.load();
        world
            .generated_spawns
            .interrupt_after_arrival(&world.level, origin, destination, || {})
            .await?;
        let reopened = test_world(&folder);
        if destination_first {
            reopened.level.load_entity_chunk(destination).await?;
        }
        for pos in [origin, vehicle_origin] {
            let source = reopened.level.load_entity_chunk(pos).await?;
            assert!(source.data.lock().unwrap().is_empty());
        }
        let saved = reopened.level.load_entity_chunk(destination).await?;
        let records = saved.data.lock().unwrap().clone();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].get_uuid("UUID"), Some(vehicle_id));
        assert!(EntityMove::contains(&records[0], rider_id));
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn late_passenger_requires_a_new_origin_selection_before_transfer()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::level::EntityMove;

    for destination_first in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 0.5);
        let rider = cow_for_save_test(&world, 1056.5);
        let origin = vehicle.get_entity().chunk_pos.load();
        let other = rider.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(origin).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(vehicle.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&vehicle));
        world.spawn_entity_non_save(rider.clone());
        world.snapshot_entities(true, false, &[]).await?;
        for member in [&vehicle, &rider] {
            member.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
        }
        let destination = vehicle.get_entity().chunk_pos.load();
        let result = world
            .generated_spawns
            .interrupt_after_arrival(&world.level, origin, destination, || {
                vehicle
                    .get_entity()
                    .add_passenger_silently(vehicle.clone(), rider.clone());
            })
            .await;
        assert_eq!(
            result.unwrap_err(),
            "Passenger origins changed during transfer"
        );
        assert!(
            !world
                .level
                .level_folder
                .dim_folder
                .join("data/pumpkin_entity_moves.json")
                .exists()
        );
        let target = world.level.load_entity_chunk(destination).await?;
        assert!(target.data.lock().unwrap().is_empty());

        world
            .generated_spawns
            .interrupt_after_arrival(&world.level, origin, destination, || {})
            .await?;
        let reopened = test_world(&folder);
        if destination_first {
            reopened.level.load_entity_chunk(destination).await?;
        }
        for pos in [origin, other] {
            let saved = reopened.level.load_entity_chunk(pos).await?;
            assert!(saved.data.lock().unwrap().is_empty());
        }
        let arrival = reopened.level.load_entity_chunk(destination).await?;
        let records = arrival.data.lock().unwrap().clone();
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

#[tokio::test]
async fn generated_tree_keeps_the_riders_origin_until_the_move_is_durable()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_world::level::EntityMove;

    for (unload, destination_first) in [(false, false), (false, true), (true, false), (true, true)]
    {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 0.5);
        let rider = cow_for_save_test(&world, 1056.5);
        let destination = vehicle.get_entity().chunk_pos.load();
        let origin = rider.get_entity().chunk_pos.load();
        let rider_id = rider.get_entity().entity_uuid;
        let chunk = world.level.load_entity_chunk(destination).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(vehicle.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&vehicle));
        world.spawn_entity_non_save(rider.clone());
        world.snapshot_entities(true, false, &[]).await?;
        let original = world.level.load_entity_chunk(origin).await?;
        assert!(EntityMove::contains(
            &original.data.lock().unwrap()[0],
            rider_id
        ));

        rider.get_entity().set_pos(vehicle.get_entity().pos.load());
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), rider.clone());
        assert!(rider.get_entity().has_vehicle());
        if unload {
            // Model a link committed after the unload synchronized its transfers.
            let positions = [destination].into_iter().collect();
            world.begin_cargo_capture();
            let (mut groups, busy) = world.capture_entity_chunks(
                &world.entities.load_full(),
                &positions,
                Some(&positions),
                true,
            );
            assert!(busy.is_empty());
            assert!(world.detach_saved_entities(&mut groups).is_empty());
            assert!(groups.is_empty());
            assert!(!vehicle.get_entity().is_removed());
            world.remove_entities_in_chunks([destination]).await;
            assert!(vehicle.get_entity().is_removed());
            world.level.sync_entity_snapshots(&[destination]).await?;
        } else {
            let mount = vehicle.clone();
            let passenger = rider.clone();
            *world.after_entity_capture.lock().unwrap() = Some(Box::new(move || {
                mount
                    .get_entity()
                    .remove_passenger_sync(passenger.get_entity().entity_id);
            }));
            world.snapshot_entities(true, false, &[]).await?;
            assert!(!rider.get_entity().has_vehicle());
        }

        let reopened = test_world(&folder);
        if destination_first {
            reopened.level.load_entity_chunk(destination).await?;
        }
        let source = reopened.level.load_entity_chunk(origin).await?;
        assert!(source.data.lock().unwrap().is_empty());
        let target = reopened.level.load_entity_chunk(destination).await?;
        let loaded = reopened
            .activate_entity_chunk(&target)
            .ok_or("already active")?;
        assert_eq!(loaded.len(), 2);
        let restored = reopened
            .get_entity_by_uuid(rider_id)
            .ok_or("missing rider")?;
        assert_eq!(restored.get_entity().has_vehicle(), unload);
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn rider_spawned_after_selection_is_not_revived_when_the_vehicle_moves()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::level::EntityMove;

    for destination_first in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 0.5);
        let origin = vehicle.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(origin).await?;
        world.activate_entity_chunk(&chunk);
        world.spawn_entity_non_save(vehicle.clone());
        world.record_generated_entities(&chunk, 1, std::slice::from_ref(&vehicle));
        vehicle.get_entity().set_pos(Vector3::new(528.5, 64.0, 0.5));
        let dormant = vehicle.get_entity().chunk_pos.load();
        world.remove_entities_in_chunks([origin]).await;

        let rider = cow_for_save_test(&world, 528.5);
        let rider_id = rider.get_entity().entity_uuid;
        let joining = world.clone();
        let mount = vehicle.clone();
        let passenger = rider.clone();
        *world.before_entity_capture.lock().unwrap() = Some(Box::new(move || {
            joining.spawn_entity_non_save(passenger.clone());
            mount
                .get_entity()
                .add_passenger_silently(mount.clone(), passenger);
        }));
        world.snapshot_entities(true, false, &[]).await?;
        let previous = world.level.load_entity_chunk(dormant).await?;
        assert!(EntityMove::contains(
            &previous.data.lock().unwrap()[0],
            rider_id
        ));

        vehicle
            .get_entity()
            .remove_passenger_sync(rider.get_entity().entity_id);
        world.remove_entity(rider.as_ref());
        assert!(rider.get_entity().is_removed());
        vehicle
            .get_entity()
            .set_pos(Vector3::new(1056.5, 64.0, 0.5));
        let destination = vehicle.get_entity().chunk_pos.load();
        world.snapshot_entities(true, false, &[]).await?;

        let reopened = test_world(&folder);
        if destination_first {
            reopened.level.load_entity_chunk(destination).await?;
        }
        let source = reopened.level.load_entity_chunk(dormant).await?;
        assert!(source.data.lock().unwrap().is_empty());
        let target = reopened.level.load_entity_chunk(destination).await?;
        let loaded = reopened
            .activate_entity_chunk(&target)
            .ok_or("already active")?;
        assert!(
            matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == vehicle.get_entity().entity_uuid)
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn remount_in_a_dormant_chunk_replaces_the_standalone_rider()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let vehicle = cow_for_save_test(&world, 0.5);
    let rider = cow_for_save_test(&world, 0.5);
    move_generated_vehicle(&world, &vehicle, &rider).await?;
    let destination = vehicle.get_entity().chunk_pos.load();
    world.snapshot_entities(true, false, &[]).await?;
    let dormant = world.level.load_entity_chunk(destination).await?;
    assert_eq!(dormant.data.lock().unwrap().len(), 2);
    vehicle
        .get_entity()
        .add_passenger_silently(vehicle.clone(), rider.clone());
    world.snapshot_entities(true, false, &[]).await?;

    let reopened = test_world(&folder);
    let saved = reopened.level.load_entity_chunk(destination).await?;
    assert_eq!(saved.data.lock().unwrap().len(), 1);
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    assert_eq!(loaded.len(), 2);
    let registered = reopened
        .get_entity_by_uuid(rider.get_entity().entity_uuid)
        .ok_or("missing rider")?;
    let mount = reopened
        .get_entity_by_uuid(vehicle.get_entity().entity_uuid)
        .ok_or("missing vehicle")?;
    let passenger = mount
        .get_entity()
        .get_first_passenger()
        .ok_or("missing passenger")?;
    assert!(Arc::ptr_eq(&registered, &passenger));
    reopened.level.shutdown().await;
    world.level.shutdown().await;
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
            world.snapshot_entities(true, false, &[]).await?;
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
    assert!(world.snapshot_entities(true, false, &[]).await.is_err());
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
    world.snapshot_entities(true, false, &[]).await?;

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
    assert!(world.snapshot_entities(true, false, &[]).await.is_err());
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
async fn protecting_a_blocked_rider_keeps_the_replacement_passenger()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    for busy in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 0.5);
        let former = cow_for_save_test(&world, 0.5);
        let replacement = cow_for_save_test(&world, 0.5);
        let origin = vehicle.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(origin).await?;
        world.activate_entity_chunk(&chunk);
        let entities = [vehicle.clone(), former.clone(), replacement.clone()];
        for entity in &entities {
            world.spawn_entity_non_save(entity.clone());
        }
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), former.clone());
        world.record_generated_entities(&chunk, 1, &entities);
        world.snapshot_entities(true, false, &[]).await?;
        assert_eq!(chunk.data.lock().unwrap().len(), 2);

        vehicle
            .get_entity()
            .remove_passenger_sync(former.get_entity().entity_id);
        former.get_entity().set_pos(Vector3::new(1024.5, 64.0, 0.5));
        let destination = former.get_entity().chunk_pos.load();
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), replacement.clone());
        assert!(replacement.get_entity().has_vehicle());
        let claim = if busy {
            Some(world.claim_hopper_transfer([destination]))
        } else {
            unsupported_entity_file(&world, Vector2::new(2, 0))?;
            None
        };
        let incomplete = world.snapshot_entities(true, false, &[]).await?;
        assert!(incomplete.contains(destination));
        assert!(!incomplete.contains(origin));
        drop(claim);

        let reopened = test_world(&folder);
        let saved = reopened.level.load_entity_chunk(origin).await?;
        let mut ids = Vec::new();
        for record in saved.data.lock().unwrap().iter() {
            crate::data::player_server::vehicle_ids(record, &mut ids);
        }
        assert_eq!(ids.len(), entities.len());
        for entity in &entities {
            assert!(ids.contains(&entity.get_entity().entity_uuid));
        }
        let loaded = reopened
            .activate_entity_chunk(&saved)
            .ok_or("already active")?;
        assert_eq!(loaded.len(), 3);
        let old_rider = reopened
            .get_entity_by_uuid(former.get_entity().entity_uuid)
            .ok_or("missing former rider")?;
        assert_eq!(
            old_rider
                .get_entity()
                .get_vehicle()
                .map(|root| root.get_entity().entity_uuid),
            Some(vehicle.get_entity().entity_uuid)
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn discarded_members_do_not_return_from_a_protected_dormant_vehicle()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    for (generated, discard) in [false, true]
        .into_iter()
        .flat_map(|generated| (0..3).map(move |member| (generated, member)))
    {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let x = if generated { 0.5 } else { 528.5 };
        let vehicle = cow_for_save_test(&world, x);
        let former = cow_for_save_test(&world, x);
        if generated {
            move_generated_vehicle(&world, &vehicle, &former).await?;
        } else {
            world.spawn_entity_non_save(vehicle.clone());
            world.spawn_entity_non_save(former.clone());
            vehicle
                .get_entity()
                .add_passenger_silently(vehicle.clone(), former.clone());
            assert!(former.get_entity().has_vehicle());
            world.snapshot_entities(true, false, &[]).await?;
            vehicle
                .get_entity()
                .remove_passenger_sync(former.get_entity().entity_id);
        }
        let dormant = vehicle.get_entity().chunk_pos.load();
        former.get_entity().set_pos(Vector3::new(1024.5, 64.0, 0.5));
        unsupported_entity_file(&world, Vector2::new(2, 0))?;
        let replacement = cow_for_save_test(&world, 528.5);
        world.spawn_entity_non_save(replacement.clone());
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), replacement.clone());
        assert!(replacement.get_entity().has_vehicle());
        let incomplete = world.snapshot_entities(true, false, &[]).await?;
        assert!(incomplete.contains(former.get_entity().chunk_pos.load()));
        let chunk = world.level.load_entity_chunk(dormant).await?;
        let id = replacement.get_entity().entity_uuid;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .any(|record| record.get_uuid("UUID") == Some(id))
        );

        vehicle
            .get_entity()
            .remove_passenger_sync(replacement.get_entity().entity_id);
        former.get_entity().set_pos(vehicle.get_entity().pos.load());
        let members = [&vehicle, &former, &replacement];
        let removed = members[discard];
        world.remove_entity(removed.as_ref());
        assert!(removed.get_entity().is_removed());
        world.snapshot_entities(true, false, &[]).await?;

        let reopened = test_world(&folder);
        let saved = reopened.level.load_entity_chunk(dormant).await?;
        let mut ids = Vec::new();
        for record in saved.data.lock().unwrap().iter() {
            crate::data::player_server::vehicle_ids(record, &mut ids);
        }
        assert_eq!(ids.len(), 2);
        for (index, member) in members.into_iter().enumerate() {
            assert_eq!(
                ids.contains(&member.get_entity().entity_uuid),
                index != discard
            );
        }
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn blocked_vehicle_defers_a_replacement_from_another_chunk()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_util::math::vector3::Vector3;

    for (generated, source_first, interrupted) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (false, true, true),
    ] {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 0.5);
        let former = cow_for_save_test(&world, 0.5);
        let replacement = cow_for_save_test(&world, 528.5);
        let origin = vehicle.get_entity().chunk_pos.load();
        let other = replacement.get_entity().chunk_pos.load();
        let chunk = world.level.load_entity_chunk(origin).await?;
        world.activate_entity_chunk(&chunk);
        for entity in [&vehicle, &former, &replacement] {
            world.spawn_entity_non_save(entity.clone());
        }
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), former.clone());
        world.record_generated_entities(&chunk, 1, &[vehicle.clone(), former.clone()]);
        if generated {
            let saved = world.level.load_entity_chunk(other).await?;
            world.record_generated_entities(&saved, 2, std::slice::from_ref(&replacement));
        }
        world.snapshot_entities(true, false, &[]).await?;
        let previous = world.level.load_entity_chunk(other).await?;
        let id = replacement.get_entity().entity_uuid;
        assert_eq!(previous.data.lock().unwrap()[0].get_uuid("UUID"), Some(id));

        vehicle
            .get_entity()
            .remove_passenger_sync(former.get_entity().entity_id);
        former.get_entity().set_pos(Vector3::new(1024.5, 64.0, 0.5));
        unsupported_entity_file(&world, Vector2::new(2, 0))?;
        replacement
            .get_entity()
            .set_pos(vehicle.get_entity().pos.load());
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), replacement.clone());
        assert!(replacement.get_entity().has_vehicle());
        let independent = cow_for_save_test(&world, 1584.5);
        world.spawn_entity_non_save(independent.clone());
        let incomplete = world.snapshot_entities(true, false, &[]).await?;
        assert!(incomplete.contains(former.get_entity().chunk_pos.load()));
        assert!(!incomplete.contains(independent.get_entity().chunk_pos.load()));

        let order = if source_first {
            [other, origin]
        } else {
            [origin, other]
        };
        let members = [&vehicle, &former, &replacement, &independent];
        check_deferred_rider(&folder, order, members).await?;

        vehicle
            .get_entity()
            .remove_passenger_sync(replacement.get_entity().entity_id);
        former.get_entity().set_pos(vehicle.get_entity().pos.load());
        if interrupted {
            world
                .generated_spawns
                .interrupt_after_arrival(&world.level, other, origin, || {})
                .await?;
        } else {
            world.snapshot_entities(true, false, &[]).await?;
        }
        let reopened = test_world(&folder);
        for pos in order {
            let saved = reopened.level.load_entity_chunk(pos).await?;
            let mut ids = Vec::new();
            for record in saved.data.lock().unwrap().iter() {
                crate::data::player_server::vehicle_ids(record, &mut ids);
            }
            if pos == origin {
                assert_eq!(ids.len(), 3);
                assert!(ids.contains(&id));
                assert!(ids.contains(&former.get_entity().entity_uuid));
                assert!(ids.contains(&vehicle.get_entity().entity_uuid));
            } else {
                assert!(ids.is_empty());
            }
        }
        reopened.level.shutdown().await;
        world.level.shutdown().await;
    }
    Ok(())
}

async fn check_deferred_rider(
    folder: &tempfile::TempDir,
    [first, second]: [Vector2<i32>; 2],
    [vehicle, former, replacement, independent]: [&Arc<dyn crate::entity::EntityBase>; 4],
) -> Result<(), Box<dyn std::error::Error>> {
    let reopened = crate::entity::ai::test_support::world(folder);
    for pos in [first, second] {
        let saved = reopened.level.load_entity_chunk(pos).await?;
        let mut ids = Vec::new();
        for record in saved.data.lock().unwrap().iter() {
            crate::data::player_server::vehicle_ids(record, &mut ids);
        }
        if pos == vehicle.get_entity().chunk_pos.load() {
            assert_eq!(
                ids,
                [
                    vehicle.get_entity().entity_uuid,
                    former.get_entity().entity_uuid
                ]
            );
        } else {
            assert_eq!(ids, [replacement.get_entity().entity_uuid]);
        }
    }
    let healthy = reopened
        .level
        .load_entity_chunk(independent.get_entity().chunk_pos.load())
        .await?;
    assert_eq!(
        healthy.data.lock().unwrap()[0].get_uuid("UUID"),
        Some(independent.get_entity().entity_uuid)
    );
    reopened.level.shutdown().await;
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
async fn watched_activation_waits_for_uuid_release() -> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, ai::test_support};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::chunk::ChunkData;
    use std::time::Duration;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "WaitingForUuid")?;
    player.get_entity().set_pos(super::vehicle_tests::CENTER);
    super::vehicle_tests::watch_vehicle_chunk(&player)?;
    let cow = cow_for_save_test(&world, 8.5);
    let pos = cow.get_entity().chunk_pos.load();
    world.level.mark_chunks_as_newly_watched(&[pos]);
    world
        .level
        .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
    world.maintain_regions().await?;
    let chunk = world.level.load_entity_chunk(pos).await?;
    let mut record = NbtCompound::new();
    cow.write_nbt(&mut record);
    chunk.data.lock().unwrap().push(record);
    let id = cow.get_entity().entity_uuid;
    let busy = world
        .try_claim_entity_uuid(id)
        .ok_or("missing reservation")?;
    let mut activation = std::pin::pin!(world.activate_watched_chunk(&player, &chunk, pos));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !busy.has_waiters() {
            assert!(futures::poll!(&mut activation).is_pending());
            tokio::task::yield_now().await;
        }
    })
    .await?;
    for _ in 0..3 {
        tokio::task::yield_now().await;
        assert!(futures::poll!(&mut activation).is_pending());
        assert!(chunk.activation_lock.try_lock().is_ok());
        assert!(chunk.live_revision().is_none());
    }
    drop(busy);
    tokio::time::timeout(Duration::from_secs(5), activation).await?;
    let revision = chunk.live_revision().ok_or("not activated")?;
    world.activate_watched_chunk(&player, &chunk, pos).await;
    assert_eq!(chunk.live_revision(), Some(revision));
    assert!(world.get_entity_by_uuid(id).is_some());
    assert_eq!(world.entities.load().len(), 1);
    world.level.mark_chunk_as_not_watched(pos);
    player.client.java().ok_or("missing Java client")?.close();
    server.shutdown().await;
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
async fn a_gateway_waits_for_the_boats_destination_before_moving_it()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        block::{
            BlockBehaviour, OnEntityCollisionArgs, blocks::end_gateway::EndGatewayBlock,
            entities::end_gateway::EndGatewayBlockEntity,
        },
        entity::{ai::test_support, r#type::from_type},
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let entry = BlockPos::new(8, 64, 8);
    let exit = BlockPos::new(4104, 64, 8);
    let chunks = [entry.chunk_position(), exit.chunk_position()];
    for chunk in chunks {
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    let gateway = Arc::new(EndGatewayBlockEntity::new(entry));
    gateway.set_exit_position(exit, true);
    world.add_block_entity(gateway);
    let start = Vector3::new(8.5, 64., 8.5);
    let boat = from_type(&EntityType::OAK_BOAT, start, &world, uuid::Uuid::new_v4());
    assert!(world.add_entity_silent(boat.clone()));
    world.level.maintain_regions_for(chunks).await?;
    let source = world
        .regions()
        .region_at(chunks[0])
        .ok_or("missing entrance")?;
    let destination = world.regions().region_at(chunks[1]).ok_or("missing exit")?;
    let exit_owner = world.regions().owner(destination)?;
    let held = exit_owner.begin(destination).await?;
    world
        .regions()
        .owner(source)?
        .try_run(|_| {
            EndGatewayBlock.on_entity_collision(OnEntityCollisionArgs {
                server: &server,
                world: &world,
                block: &Block::END_GATEWAY,
                state: Block::END_GATEWAY.default_state,
                position: &entry,
                entity: boat.as_ref(),
            });
            boat.get_entity().base_tick(boat.as_ref());
            assert_eq!(boat.get_entity().pos.load(), start);
        })?
        .ok_or("entrance busy")?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while world.pending_portal_teleports.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let mut drain = std::pin::pin!(world.drain_pending_portal_teleports());
    assert!(futures::poll!(&mut drain).is_pending());
    assert_eq!(boat.get_entity().pos.load(), start);
    drop(held);
    let released = exit_owner.completed_operations();
    tokio::time::timeout(std::time::Duration::from_secs(5), drain).await??;
    // A pending worker reply alone doesn't prove the gateway reserved the exit.
    assert_eq!(exit_owner.completed_operations(), released + 1);
    assert_eq!(boat.get_entity().pos.load(), exit.to_f64());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn portal_lookup_retains_an_unloaded_exit_until_the_transfer_finishes()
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
    let id = cow.get_entity().entity_id;
    world.spawn_entity_non_save(cow.clone());
    world.level.maintain_regions().await?;
    let destination = Vector3::new(528.5, 64.0, 0.5);
    let chunk = BlockPos::floored_v(destination).chunk_position();
    let exit = || {
        super::portal::PortalDestination::Ready(super::portal::TeleportTransition::absolute(
            world.clone(),
            destination,
            None,
            None,
        ))
    };
    let mut lookup = std::pin::pin!(world.queue_portal_teleport(
        id,
        cow.get_entity().invalidate_pending_teleports(),
        super::TeleportCause::NetherPortal,
        exit(),
    ));
    assert!(futures::poll!(&mut lookup).is_pending());
    assert!(world.pending_portal_teleports.is_empty());
    let loaded = pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y);
    world.level.loaded_chunks.insert(chunk, loaded.clone());
    world.level.chunk_listener.process_new_chunk(chunk, &loaded);
    tokio::time::timeout(std::time::Duration::from_secs(5), lookup).await?;
    assert!(world.level.is_chunk_retained(&chunk));
    world.drain_pending_portal_teleports().await?;
    assert_eq!(cow.get_entity().pos.load(), destination);
    assert!(world.pending_portal_teleports.is_empty());
    // A successful crossing replaces the lookup ticket with a timed portal ticket.
    assert!(world.has_portal_ticket(chunk));
    world.level_time.lock().map_err(|_| "level time")?.world_age +=
        super::World::PORTAL_TICKET_TIMEOUT;
    world.collect_portal_chunks(&mut rustc_hash::FxHashSet::default());
    assert!(!world.level.is_chunk_retained(&chunk));

    // A newer teleport wins even if a previous lookup finished first.
    world
        .queue_portal_teleport(
            id,
            cow.get_entity().invalidate_pending_teleports(),
            super::TeleportCause::NetherPortal,
            exit(),
        )
        .await;
    cow.get_entity().invalidate_pending_teleports();
    let newer = Vector3::new(529.5, 64.0, 0.5);
    cow.get_entity().set_pos(newer);
    world.drain_pending_portal_teleports().await?;
    assert_eq!(cow.get_entity().pos.load(), newer);
    assert!(!world.level.is_chunk_retained(&chunk));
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
    assert!(world.snapshot_entities(true, false, &[]).await.is_err());
    world.remove_entities_in_chunks([pos]).await;
    assert_eq!(world.entities.load().len(), 1);
    assert!(chunk.data.lock().unwrap().is_empty());
    drop(registration);

    world.snapshot_entities(true, false, &[]).await?;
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
    let cow: std::sync::Arc<dyn EntityBase> = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    let pos = cow.get_entity().chunk_pos.load();
    let uuid = cow.get_entity().entity_uuid;
    world.spawn_entity_non_save(cow.clone());

    let chunk = world.level.get_entity_chunk(pos).await;
    // A watcher joining during selection must keep the original live entity.
    let chunks = std::iter::once(pos).chain(std::iter::from_fn(|| {
        world.level.mark_chunks_as_newly_watched(&[pos]);
        assert!(world.activate_entity_chunk(&chunk).is_some());
        None
    }));
    world.remove_entities_in_chunks(chunks).await;
    assert!(matches!(&world.entities.load()[..], [entity] if std::sync::Arc::ptr_eq(entity, &cow)));
    assert_eq!(world.level.mark_chunks_as_not_watched([pos]), vec![pos]);

    // A watcher joins after detach, while the activation guard still protects the records.
    let chunks = [pos];
    let save = world.dimension_data_save_lock.lock().await;
    let mut unload = std::pin::pin!(world.remove_entities_in_chunks(chunks));
    assert!(futures::poll!(&mut unload).is_pending());
    assert!(world.get_entity_by_uuid(uuid).is_some());
    let watching = world.clone();
    let detached = cow.clone();
    *world.after_entity_detach.lock().unwrap() = Some(Box::new(move || {
        assert!(watching.get_entity_by_uuid(uuid).is_none());
        assert!(!detached.get_entity().is_removed());
        assert!(!watching.claim_vehicle_removal(std::slice::from_ref(&detached)));
        assert!(!detached.get_entity().is_removed());
        watching.level.mark_chunks_as_newly_watched(&[pos]);
        let chunk = watching.level.get_entity_chunk_sync(&pos).unwrap();
        assert!(watching.activate_entity_chunk(&chunk).is_none());
    }));
    drop(save);
    unload.await;
    assert!(world.after_entity_detach.lock().unwrap().is_none());
    assert!(
        cow.get_entity().removal_reason.load()
            == Some(crate::entity::RemovalReason::UnloadedToChunk)
    );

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
async fn stale_block_entity_snapshot_cannot_undo_a_save_or_removal()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_world::chunk::ChunkData;
    use std::{
        any::Any,
        sync::{Arc, Mutex, atomic::AtomicI32, atomic::Ordering::Relaxed, mpsc},
        time::Duration,
    };

    struct PausedSnapshot {
        value: AtomicI32,
        captured: mpsc::Sender<()>,
        resume: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl BlockEntity for PausedSnapshot {
        fn write_nbt(&self, nbt: &mut NbtCompound) {
            let value = self.value.load(Relaxed);
            let resume = self.resume.lock().unwrap().take();
            if let Some(resume) = resume {
                self.captured.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            nbt.put_int("value", value);
        }

        fn from_nbt(_: &NbtCompound, _: BlockPos) -> Self {
            panic!("the snapshot fixture is never loaded")
        }

        fn resource_location(&self) -> &'static str {
            ChestBlockEntity::ID
        }

        fn get_position(&self) -> BlockPos {
            BlockPos::new(1, 64, 1)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let (captured_tx, captured_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let entity = Arc::new(PausedSnapshot {
        value: AtomicI32::new(1),
        captured: captured_tx,
        resume: Mutex::new(Some(resume_rx)),
    });
    let entities: [Arc<dyn BlockEntity>; 1] = [entity.clone()];
    world.add_block_entity(entity.clone());
    std::thread::scope(|scope| {
        scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        entity.value.store(2, Relaxed);
        world.write_block_entities_to_chunk(&chunk, &entities);
        resume_tx.send(()).unwrap();
    });
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&entity.get_position())
            .and_then(|nbt| nbt.get_int("value")),
        Some(2)
    );

    let (resume_tx, resume_rx) = mpsc::channel();
    *entity.resume.lock().unwrap() = Some(resume_rx);
    let pos = entity.get_position();
    std::thread::scope(|scope| {
        scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        world.remove_block_entity(&pos);
        resume_tx.send(()).unwrap();
    });
    assert!(
        !chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .contains_key(&pos)
    );
    assert!(world.get_block_entity(&pos).is_none());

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
    world.add_block_entity(hopper.clone());

    let spawner_pos = BlockPos::new(2, 64, 1);
    let spawner = Arc::new(MobSpawnerBlockEntity::new(spawner_pos, None));
    spawner.delay.store(200, Relaxed);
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
    world.add_block_entity(furnace.clone());

    let jukebox_pos = BlockPos::new(2, 64, 1);
    let mut playing = NbtCompound::new();
    let disc = ItemStack::new(1, &Item::MUSIC_DISC_13)
        .to_nbt()
        .ok_or("missing disc NBT")?;
    playing.put("RecordItem", disc);
    playing.put_long("ticks_since_song_started", 1);
    let jukebox = Arc::new(JukeboxBlockEntity::from_nbt(&playing, jukebox_pos));
    world.add_block_entity(jukebox.clone());
    let mut jukebox_props = JukeboxLikeProperties::default(&Block::JUKEBOX);
    jukebox_props.has_record = true;
    world.write_block_state_if(
        &jukebox_pos,
        jukebox_props.to_state_id(&Block::JUKEBOX),
        |_| true,
    );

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_departure_keeps_previous_owner_until_checkpoint()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, vehicle::boat::BoatEntity};
    use crate::world::vehicle_tests::{CENTER, activate_origin_chunk, java_rider, vehicle_world};
    use pumpkin_data::entity::EntityType;
    for unsynced in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = std::sync::Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        let disk = &server.player_data_storage;
        let id = owner.gameprofile.id;
        if unsynced {
            disk.fail_next_vehicle_sync();
            assert!(disk.extract_data_and_save_player(&owner).is_err());
        } else {
            disk.extract_data_and_save_player(&owner)?;
        }
        assert!(boat.get_entity().remove_passenger(owner.entity_id()));
        owner
            .inventory()
            .set_held_item(pumpkin_data::item_stack::ItemStack::new(
                1,
                &pumpkin_data::item::Item::DIAMOND,
            ));
        owner.remove().await;
        let busy = world.dimension_data_save_lock.lock().await;
        assert!(disk.handle_player_leave(&owner).is_err());
        assert!(disk.settle_departure(&server, id).await.is_err());
        assert!(disk.load_data(&id)?.unwrap().get("RootVehicle").is_some());
        drop(busy);
        disk.settle_departure(&server, id).await?;
        assert!(disk.load_data(&id)?.unwrap().get("RootVehicle").is_none());
        assert_eq!(
            disk.load_data(&id)?
                .unwrap()
                .get_list("Inventory")
                .unwrap()
                .len(),
            1
        );
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handback_reserves_the_graph_across_dimensions() -> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, vehicle::boat::BoatEntity};
    use crate::world::vehicle_tests::{
        CENTER, activate_origin_chunk, java_rider, java_rider_with_uuid, vehicle_world,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let other = tokio::task::spawn_blocking({
        let server = server.clone();
        move || server.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
    })
    .await??;
    let disk = &server.player_data_storage;
    let (owner, _peer) = java_rider(&server, &world, "Owner")?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), owner.clone())
    );
    let id = owner.gameprofile.id;
    owner.remove().await;
    disk.handle_player_leave(&owner)?;
    let (rider, _peer) = java_rider_with_uuid(&server, &world, "Owner", id)?;
    rider.read_custom_nbt(&disk.load_data(&id)?.unwrap());
    let busy = world.dimension_data_save_lock.lock().await;
    let mut handback = std::pin::pin!(world.hand_back_vehicle(&rider, disk));
    assert!(futures::poll!(&mut handback).is_pending());
    assert!(
        other
            .try_claim_entity_uuid(boat.get_entity().entity_uuid)
            .is_none()
    );
    drop(busy);
    handback.await?;
    assert!(
        other
            .try_claim_entity_uuid(boat.get_entity().entity_uuid)
            .is_some()
    );
    other.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

impl super::World {
    pub(crate) async fn activate_before_entity_sync(
        self: &std::sync::Arc<Self>,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let _guard = self.dimension_data_save_lock.lock().await;
        self.begin_cargo_capture();
        let live = rustc_hash::FxHashSet::default();
        let (mut groups, busy) =
            self.capture_entity_chunks(&self.entities.load_full(), &live, None, false);
        assert!(busy.is_empty());
        let destinations = self
            .prepare_entity_destinations(&mut groups, &mut rustc_hash::FxHashSet::default())
            .await;
        self.save_entities_by_chunk(destinations, groups, &live, false);
        let chunk = self.level.get_entity_chunk(pos).await;
        assert!(
            self.activate_entity_chunk(&chunk)
                .ok_or("already active")?
                .is_empty()
        );
        self.level.sync_entity_snapshots(&[pos]).await?;
        Ok(())
    }
}
