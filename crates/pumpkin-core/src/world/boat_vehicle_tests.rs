use std::sync::{Arc, Mutex, PoisonError, atomic::AtomicBool, atomic::Ordering};

use pumpkin_data::{
    Block,
    entity::{EntityPose, EntityType},
    game_event::GameEvent,
    packet::CURRENT_MC_VERSION,
    sound::Sound,
};
use pumpkin_protocol::bedrock::server::player_auth_input::{InputData, SPlayerAuthInput};
use pumpkin_protocol::{
    java::client::play::CSoundEffect, packet::MultiVersionJavaPacket, ser::NetworkReadExt,
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::ChunkData;

use crate::{
    entity::{
        Entity, EntityBase, Teleported,
        passive::pig::PigEntity,
        vehicle::boat::{BEDROCK_BOAT_YAW_OFFSET, BoatEntity},
    },
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::{
            player::{player_interact_event::PlayerInteractEvent, player_teleport::TeleportCause},
            vehicle::{vehicle_exit::VehicleExitEvent, vehicle_move::VehicleMoveEvent},
            world::generic_game::GenericGameEvent,
        },
        server::packet::PacketSentEvent,
    },
    server::Server,
};

use super::{
    World,
    vehicle_tests::{
        BedrockQueue, CENTER, TestResult, activate_origin_chunk, assert_mounted, bedrock_links,
        bedrock_rider, java_rider, java_writer_fence, mark_origin_chunk_sent, mounted_java_boat,
        queue_vehicle_position, vehicle_world, watch_vehicle_chunk,
    },
};

#[tokio::test]
async fn bedrock_boats_spawn_with_shared_actor_ids_and_hull_variants() -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::{
            CAddActor,
            set_actor_data::{MetadataValue, SyncedActorDataList, entity_data_key},
        },
        codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
        packet::Packet,
        serial::PacketRead,
    };
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (viewer, _packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = viewer.client.bedrock().ok_or("Missing Bedrock client")?;
    for (entity_type, expected_id, expected_variant) in [
        (&EntityType::OAK_BOAT, "minecraft:boat", 0),
        (&EntityType::SPRUCE_BOAT, "minecraft:boat", 1),
        (&EntityType::CHERRY_CHEST_BOAT, "minecraft:chest_boat", 8),
        (&EntityType::BAMBOO_CHEST_RAFT, "minecraft:chest_boat", 7),
        (&EntityType::POPLAR_BOAT, "minecraft:boat", 10),
    ] {
        let boat = BoatEntity::new(Entity::new(world.clone(), CENTER, entity_type));
        let mut packets = Vec::new();
        boat.send_bedrock_spawn_packets(client, true, &mut |packet| packets.push(packet));
        let packet = packets.first().ok_or("No spawn packet")?;
        let (id, fields) =
            crate::net::bedrock::split_raw_packet(packet).ok_or("Invalid spawn header")?;
        assert_eq!(i32::from(id), CAddActor::PACKET_ID);
        let mut fields = fields.as_ref();
        VarLong::read(&mut fields)?;
        VarULong::read(&mut fields)?;
        assert_eq!(String::read(&mut fields)?, expected_id);
        assert_eq!(Vector3::<f32>::read(&mut fields)?.y, 64.375);
        Vector3::<f32>::read(&mut fields)?;
        assert_eq!(Vector2::<f32>::read(&mut fields)?.y, 90.0);
        f32::read(&mut fields)?;
        f32::read(&mut fields)?;
        assert_eq!(VarUInt::read(&mut fields)?.0, 0, "attribute count");
        let mut metadata = SyncedActorDataList::new();
        for _ in 0..VarUInt::read(&mut fields)?.0 {
            let key = VarUInt::read(&mut fields)?.0;
            let kind = VarUInt::read(&mut fields)?.0;
            assert_eq!(u32::from(u8::read(&mut fields)?), kind);
            let value = match kind {
                0 => MetadataValue::Byte(i8::read(&mut fields)?),
                2 => MetadataValue::Int(VarInt::read(&mut fields)?.0),
                3 => MetadataValue::Float(f32::read(&mut fields)?),
                4 => MetadataValue::String(String::read(&mut fields)?),
                7 => MetadataValue::Int64(VarLong::read(&mut fields)?.0),
                _ => return Err(format!("Unexpected boat metadata type {kind}").into()),
            };
            metadata.set(key, value);
        }
        assert!(matches!(
            metadata.0.get(&entity_data_key::VARIANT),
            Some(MetadataValue::Int(variant)) if *variant == expected_variant
        ));
        assert!(matches!(
            metadata.0.get(&entity_data_key::IS_BUOYANT),
            Some(MetadataValue::Byte(1))
        ));
        let Some(MetadataValue::String(buoyancy)) = metadata.0.get(&entity_data_key::BUOYANCY_DATA)
        else {
            return Err("Missing boat buoyancy metadata".into());
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(buoyancy)?["movement_type"],
            "waves"
        );
    }
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

fn mount_bedrock_boat(
    world: &Arc<World>,
    driver: &Arc<crate::entity::player::Player>,
) -> Arc<BoatEntity> {
    let start = CENTER.add_raw(0.0, 0.5, 0.0);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        start,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let hull = boat.get_entity();
    hull.set_rotation(90.0, 0.0);
    hull.add_passenger(boat.clone(), driver.clone());
    assert_mounted(hull, driver.get_entity());
    boat
}

fn prepare_boat_pool(world: &World) {
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 5..=11 {
        for z in 5..=11 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
            chunk.set_block_absolute_y(x, 64, z, Block::WATER.default_state.id);
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
}

#[tokio::test]
async fn empty_bedrock_boat_bobs_in_water_and_clears_the_wave_on_teleport() -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::CMoveActorDelta, codec::var_ulong::VarULong, packet::Packet,
        serial::PacketRead,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    prepare_boat_pool(&world);
    let boat = Arc::new(BoatEntity::new(Entity::from_uuid(
        uuid::Uuid::from_u128(17),
        world.clone(),
        CENTER.add_raw(0.0, 0.5, 0.0),
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let hull = boat.get_entity();
    assert!(!hull.has_passengers());
    let (observer, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    observer
        .get_entity()
        .set_pos(CENTER.add_raw(-4.0, 3.0, 0.0));
    let tracked = world
        .entity_tracker
        .get_tracked_entity(hull.entity_id)
        .ok_or("Missing boat tracker")?;
    tracked.add_pairing(&observer);

    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut hull_low, mut hull_high) = (f64::INFINITY, f64::NEG_INFINITY);
    for tick in 0..260 {
        boat.tick(boat.as_ref(), &server);
        if tick >= 120 {
            tracked.send_changes(&world);
            while let Ok(packet) = packets.try_recv() {
                if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
                    && i32::from(id) == CMoveActorDelta::PACKET_ID
                {
                    let mut data = data.as_ref();
                    if VarULong::read(&mut data)?.0 != hull.entity_id as u64 {
                        continue;
                    }
                    if bool::read(&mut data)? {
                        f32::read(&mut data)?;
                    }
                    if bool::read(&mut data)? {
                        let y = f64::from(f32::read(&mut data)?);
                        low = low.min(y);
                        high = high.max(y);
                    }
                }
            }
            hull_low = hull_low.min(hull.pos.load().y);
            hull_high = hull_high.max(hull.pos.load().y);
        }
    }
    assert!(
        (0.045..0.11).contains(&(high - low)),
        "Bedrock Y: {low}..{high}"
    );
    assert!(
        hull_high - hull_low < 0.0001,
        "Physical Y: {hull_low}..{hull_high}"
    );

    let dry = CENTER.add_raw(0.0, 4.0, 0.0);
    hull.teleport(dry, None, None, &world);
    assert_eq!(boat.bedrock_pos().y, dry.y + boat.bedrock_y_offset());
    boat.tick(boat.as_ref(), &server);
    assert_eq!(
        boat.bedrock_pos().y,
        hull.pos.load().y + boat.bedrock_y_offset()
    );
    let client = observer.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bedrock_boat_water_entry_plays_one_spatial_splash_unless_silent() -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::CLevelSoundEvent, codec::var_int::VarInt, packet::Packet,
        serial::PacketRead,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    prepare_boat_pool(&world);
    let (observer, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    observer
        .get_entity()
        .set_pos(CENTER.add_raw(-4.0, 3.0, 0.0));

    for (x_offset, silent) in [(-2.0, false), (2.0, true)] {
        let start = CENTER.add_raw(x_offset, 1.5, 0.0);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            start,
            &EntityType::OAK_BOAT,
        )));
        world.spawn_entity(boat.clone());
        let hull = boat.get_entity();
        hull.set_silent(silent);
        hull.velocity.store(Vector3::new(0.0, -0.15, 0.0));
        boat.tick(boat.as_ref(), &server);
        assert!(!hull.touching_water.load(Ordering::Relaxed));
        while packets.try_recv().is_ok() {}

        for _ in 0..15 {
            boat.tick(boat.as_ref(), &server);
        }
        assert!(hull.touching_water.load(Ordering::Relaxed));
        let mut splashes = 0;
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CLevelSoundEvent::PACKET_ID
            {
                let mut data = data.as_ref();
                if String::read(&mut data)? != "splash" {
                    continue;
                }
                let position = Vector3::<f32>::read(&mut data)?;
                assert!((position.x - start.x as f32).abs() < 0.001);
                assert!(VarInt::read(&mut data)?.0 > 0);
                assert_eq!(String::read(&mut data)?, "minecraft:boat");
                assert!(!bool::read(&mut data)?);
                assert!(!bool::read(&mut data)?);
                assert_eq!(i64::read(&mut data)?, i64::from(hull.entity_id));
                splashes += 1;
            }
        }
        assert_eq!(splashes, usize::from(!silent));
    }
    let client = observer.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "Exercise consecutive input and callback transitions on one mounted driver."
)]
async fn bedrock_boat_driver_input_updates_the_hull() -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::{
            CCorrectPlayerMovePrediction, CItemStackResponse, CSetActorMotion,
            set_actor_data::{CSetActorData, MetadataValue, entity_data_key},
        },
        bedrock::server::{
            item_stack_request::ItemStackRequest, player_action::PlayerActionType,
            player_auth_input::PlayerBlockAction,
        },
        codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
        packet::Packet,
        serial::PacketRead,
    };

    struct InputDuringMove {
        hull_id: i32,
        driver: Arc<crate::entity::player::Player>,
        packet: Mutex<Option<SPlayerAuthInput>>,
    }

    impl EventRwHandler<VehicleMoveEvent> for InputDuringMove {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut VehicleMoveEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.vehicle_id != self.hull_id {
                    return;
                }
                let packet = self
                    .packet
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(packet) = packet
                    && let Some(client) = self.driver.client.bedrock()
                {
                    client.handle_player_auth_input(&self.driver, packet, server);
                }
            })
        }
    }

    struct TeleportOnRowReset {
        boat: Arc<BoatEntity>,
        viewer: Arc<crate::entity::player::Player>,
        fired: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for TeleportOnRowReset {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let hull = self.boat.get_entity();
                if event.packet_id == CSetActorData::PACKET_ID
                    && event.player.gameprofile.id == self.viewer.gameprofile.id
                    && CSetActorData::updates_key(
                        &event.payload,
                        VarULong(hull.entity_id as u64),
                        pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                        entity_data_key::ROW_TIME_RIGHT,
                    )
                    .unwrap_or(false)
                    && !self.fired.swap(true, Ordering::Relaxed)
                {
                    hull.teleport(hull.pos.load(), None, None, &hull.world.load_full());
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    prepare_boat_pool(&world);
    let (driver, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let boat = mount_bedrock_boat(&world, &driver);
    let hull = boat.get_entity();
    let start = hull.pos.load();
    let (observer, mut observer_packets) = bedrock_rider(&server, &world, "Steve").await?;
    let tracked = world
        .entity_tracker
        .get_tracked_entity(hull.entity_id)
        .ok_or("Missing boat tracker")?;
    tracked.add_pairing(&driver);
    tracked.add_pairing(&observer);
    while packets.try_recv().is_ok() {}
    while observer_packets.try_recv().is_ok() {}
    hull.velocity_dirty.store(false, Ordering::Relaxed);
    let motion_ticks = |queue: &mut BedrockQueue| -> Result<Vec<u64>, Box<dyn std::error::Error>> {
        let mut ticks = Vec::new();
        while let Ok(packet) = queue.try_recv() {
            if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CSetActorMotion::PACKET_ID
            {
                let mut data = data.as_ref();
                if VarULong::read(&mut data)?.0 == hull.entity_id as u64 {
                    Vector3::<f32>::read(&mut data)?;
                    ticks.push(VarULong::read(&mut data)?.0);
                }
            }
        }
        Ok(ticks)
    };
    let row_times = || -> Result<[f32; 2], Box<dyn std::error::Error>> {
        let metadata = boat
            .entity_bedrock_spawn_metadata()
            .ok_or("Missing boat metadata")?;
        let time = |key| match metadata.0.get(&key) {
            Some(MetadataValue::Float(time)) => Ok(*time),
            _ => Err("Missing Bedrock row time"),
        };
        Ok([
            time(entity_data_key::ROW_TIME_LEFT)?,
            time(entity_data_key::ROW_TIME_RIGHT)?,
        ])
    };

    let input = |tick, direction| vehicle_prediction_input(boat.as_ref(), tick, direction);
    client.handle_player_auth_input(&driver, input(1, Some(InputData::Up)), &server);
    assert_eq!(hull.pos.load(), start);
    boat.tick(boat.as_ref(), &server);
    assert!((hull.pos.load().x - 8.433175).abs() < 0.0001);
    assert!((hull.pos.load().z - start.z).abs() < 0.0001);
    assert_eq!(hull.yaw.load().to_bits(), 90.0f32.to_bits());
    let [left, right] = row_times()?;
    assert!((left - 0.04125).abs() < 0.0001);
    assert!((right - left).abs() < 0.0001);
    let mut row_updates = [false; 2];
    while let Ok(packet) = observer_packets.try_recv() {
        if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CSetActorData::PACKET_ID
        {
            for (updated, key) in row_updates.iter_mut().zip([
                entity_data_key::ROW_TIME_LEFT,
                entity_data_key::ROW_TIME_RIGHT,
            ]) {
                *updated |= CSetActorData::updates_key(
                    &data,
                    VarULong(hull.entity_id as u64),
                    pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                    key,
                )?;
            }
        }
    }
    assert_eq!(row_updates, [true; 2]);
    tracked.send_changes(&world);
    assert!(motion_ticks(&mut packets)?.is_empty());
    assert_eq!(motion_ticks(&mut observer_packets)?, [0]);

    client.handle_player_auth_input(&driver, input(2, Some(InputData::Right)), &server);
    client.handle_player_auth_input(&driver, input(1, Some(InputData::Left)), &server);
    assert_eq!(client.input_tick.load(Ordering::Acquire), 2);
    boat.tick(boat.as_ref(), &server);
    let yaw_after_turn = hull.yaw.load();
    assert!((yaw_after_turn - 91.7226).abs() < 0.001);
    let [left, right] = row_times()?;
    assert!((left - 0.081125).abs() < 0.0001);
    assert_eq!(right, 0.0);

    client.handle_player_auth_input(&driver, input(3, None), &server);
    boat.tick(boat.as_ref(), &server);
    let release_turn = hull.yaw.load() - yaw_after_turn;
    assert!((release_turn - (yaw_after_turn - 90.0) * 0.81).abs() < 0.001);
    assert_eq!(row_times()?, [0.0; 2]);
    assert_mounted(hull, driver.get_entity());
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [3]);
    assert_eq!(motion_ticks(&mut observer_packets)?, [0]);

    driver.tick_counter.fetch_add(6, Ordering::Relaxed);
    assert_mounted(hull, driver.get_entity());
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [0]);
    assert_eq!(motion_ticks(&mut observer_packets)?, [0]);

    client.handle_player_auth_input(&driver, input(4, None), &server);
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [0]);
    assert_eq!(motion_ticks(&mut observer_packets)?, [0]);

    driver.tick_counter.fetch_add(6, Ordering::Relaxed);
    boat.tick(boat.as_ref(), &server);
    for _ in 0..=tracked.update_interval {
        tracked.send_changes(&world);
    }
    assert_eq!(motion_ticks(&mut packets)?, [0]);
    assert_eq!(motion_ticks(&mut observer_packets)?, [0]);

    while packets.try_recv().is_ok() {}
    let mut mismatched_prediction = input(9, None);
    mismatched_prediction.position.x += 0.75;
    client.handle_player_auth_input(&driver, mismatched_prediction, &server);
    boat.tick(boat.as_ref(), &server);
    let correction = std::iter::from_fn(|| packets.try_recv().ok())
        .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
        .find_map(|(id, data)| {
            (i32::from(id) == CCorrectPlayerMovePrediction::PACKET_ID).then_some(data)
        })
        .ok_or("Missing vehicle prediction correction")?;
    let mut correction = correction.as_ref();
    assert_eq!(u8::read(&mut correction)?, 1);
    assert_eq!(
        Vector3::<f32>::read(&mut correction)?,
        boat.bedrock_pos().to_f32_lossy()
    );

    client.handle_player_auth_input(&driver, input(10, Some(InputData::Up)), &server);
    hull.teleport(start, Some(90.0), Some(0.0), &world);
    hull.velocity.store(Vector3::default());
    assert_mounted(hull, driver.get_entity());
    while packets.try_recv().is_ok() {}
    boat.tick(boat.as_ref(), &server);
    assert!((hull.pos.load().x - start.x).abs() < 0.0001);
    assert_eq!(hull.yaw.load().to_bits(), 90.0f32.to_bits());
    assert!(
        !std::iter::from_fn(|| packets.try_recv().ok())
            .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
            .any(|(id, _)| i32::from(id) == CCorrectPlayerMovePrediction::PACKET_ID)
    );

    let mut processed = input(11, Some(InputData::Up));
    processed.position.x += 1.0;
    let mut pending = input(12, Some(InputData::Right));
    pending.position.x += 1.0;
    let during_move = Arc::new(InputDuringMove {
        hull_id: hull.entity_id,
        driver: driver.clone(),
        packet: Mutex::new(Some(pending)),
    });
    server
        .plugin_manager
        .register_blocking::<VehicleMoveEvent, _>(during_move.clone(), EventPriority::Normal, None);
    client.handle_player_auth_input(&driver, processed, &server);
    boat.tick(boat.as_ref(), &server);
    assert!(
        during_move
            .packet
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    let correction = std::iter::from_fn(|| packets.try_recv().ok())
        .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
        .find_map(|(id, data)| {
            (i32::from(id) == CCorrectPlayerMovePrediction::PACKET_ID).then_some(data)
        })
        .ok_or("Missing correction for the processed frame")?;
    let mut correction = correction.as_ref();
    assert_eq!(u8::read(&mut correction)?, 1);
    Vector3::<f32>::read(&mut correction)?;
    Vector3::<f32>::read(&mut correction)?;
    Vector2::<f32>::read(&mut correction)?;
    if bool::read(&mut correction)? {
        f32::read(&mut correction)?;
    }
    bool::read(&mut correction)?;
    assert_eq!(VarULong::read(&mut correction)?.0, 11);

    boat.tick(boat.as_ref(), &server);
    client.handle_player_auth_input(&driver, input(13, Some(InputData::Left)), &server);
    client.handle_player_auth_input(&driver, input(14, Some(InputData::Right)), &server);

    boat.tick(boat.as_ref(), &server);
    let [left, right] = row_times()?;
    assert_eq!(left, 0.0);
    assert!(right > 0.0);
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [13]);

    boat.tick(boat.as_ref(), &server);
    let [left, right] = row_times()?;
    assert!(left > 0.0);
    assert_eq!(right, 0.0);
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [14]);

    client.handle_player_auth_input(&driver, input(15, None), &server);
    driver.set_movement_locked(true);
    boat.tick(boat.as_ref(), &server);
    assert_eq!(row_times()?, [0.0; 2]);
    driver.set_movement_locked(false);
    boat.tick(boat.as_ref(), &server);
    assert_eq!(row_times()?, [0.0; 2]);
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [15]);

    let above_water = CENTER.add_raw(0.0, 1.2, 0.0);
    hull.teleport(above_water, Some(90.0), Some(0.0), &world);
    hull.velocity.store(Vector3::new(0.0, -0.5, 0.0));
    boat.tick(boat.as_ref(), &server);
    assert!(hull.pos.load().y < 65.0);
    assert!(hull.pos.load().y > 64.5);
    assert_mounted(hull, driver.get_entity());

    client.handle_player_auth_input(&driver, input(16, Some(InputData::Left)), &server);
    client.handle_player_auth_input(&driver, input(17, None), &server);
    boat.tick(boat.as_ref(), &server);
    assert_eq!(hull.yaw.load().to_bits(), 90.0f32.to_bits());
    assert_eq!(row_times()?, [0.0; 2]);
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [0]);

    boat.tick(boat.as_ref(), &server);
    let [left, right] = row_times()?;
    assert_eq!(left, 0.0);
    assert!(right > 0.0);
    assert!(hull.yaw.load() < 90.0);
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [16]);

    boat.tick(boat.as_ref(), &server);
    assert_eq!(row_times()?, [0.0; 2]);
    hull.set_velocity(hull.velocity.load());
    assert_eq!(motion_ticks(&mut packets)?, [17]);

    client.handle_player_auth_input(&driver, input(18, Some(InputData::Left)), &server);
    boat.tick(boat.as_ref(), &server);
    assert!(row_times()?[1] > 0.0);
    driver.set_movement_locked(true);
    let locked_yaw = driver.get_entity().yaw.load();
    let mut locked = input(19, None);
    locked.yaw = locked_yaw + 45.0;
    let inventory_request = |request_id| ItemStackRequest {
        request_id,
        actions: Vec::new(),
        filter_strings: Vec::new(),
        filter_cause: 0,
    };
    let assert_acknowledged = |packets: &mut BedrockQueue, request_id: VarInt| -> TestResult {
        let response = std::iter::from_fn(|| packets.try_recv().ok())
            .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
            .find_map(|(id, data)| (i32::from(id) == CItemStackResponse::PACKET_ID).then_some(data))
            .ok_or("Missing inventory acknowledgement")?;
        let mut response = response.as_ref();
        assert_eq!(VarUInt::read(&mut response)?.0, 1);
        let status = u8::read(&mut response)?;
        assert_eq!(VarInt::read(&mut response)?, request_id);
        assert_eq!(status, 0);
        Ok(())
    };
    locked.item_stack_request = Some(inventory_request(VarInt(190)));
    client.handle_player_auth_input(&driver, locked, &server);
    assert_eq!(
        driver.get_entity().yaw.load().to_bits(),
        locked_yaw.to_bits()
    );
    assert_acknowledged(&mut packets, VarInt(190))?;
    assert!(
        driver
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    driver.set_movement_locked(false);
    boat.tick(boat.as_ref(), &server);
    assert_eq!(row_times()?, [0.0; 2]);

    client.handle_player_auth_input(&driver, input(20, Some(InputData::Left)), &server);
    boat.tick(boat.as_ref(), &server);
    assert!(row_times()?[1] > 0.0);
    while observer_packets.try_recv().is_ok() {}
    let reset = Arc::new(TeleportOnRowReset {
        boat: boat.clone(),
        viewer: observer.clone(),
        fired: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(reset.clone(), EventPriority::Normal, None);
    let mut peek_row_packets = || {
        std::iter::from_fn(|| observer_packets.try_recv().ok())
            .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
            .filter_map(|(id, data)| {
                (i32::from(id) == CSetActorData::PACKET_ID
                    && CSetActorData::updates_key(
                        &data,
                        VarULong(hull.entity_id as u64),
                        pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                        entity_data_key::ROW_TIME_RIGHT,
                    )
                    .unwrap_or(false))
                .then_some(data)
            })
            .collect::<Vec<_>>()
    };
    client.handle_player_auth_input(&driver, input(21, None), &server);
    boat.tick(boat.as_ref(), &server);
    assert!(reset.fired.load(Ordering::Relaxed));
    assert!(peek_row_packets().is_empty());
    assert_eq!(row_times()?, [0.0; 2]);
    boat.tick(boat.as_ref(), &server);
    let repair = peek_row_packets();
    let [repair] = repair.as_slice() else {
        return Err("Expected one row metadata repair".into());
    };
    let mut repair = repair.as_ref();
    assert_eq!(VarULong::read(&mut repair)?.0, hull.entity_id as u64);
    assert_eq!(VarUInt::read(&mut repair)?.0, 2);
    let mut repaired_rows = [false; 2];
    for _ in 0..2 {
        let key = VarUInt::read(&mut repair)?.0;
        assert_eq!(VarUInt::read(&mut repair)?.0, 3);
        assert_eq!(u8::read(&mut repair)?, 3);
        assert_eq!(f32::read(&mut repair)?.to_bits(), 0.0f32.to_bits());
        match key {
            entity_data_key::ROW_TIME_LEFT => repaired_rows[0] = true,
            entity_data_key::ROW_TIME_RIGHT => repaired_rows[1] = true,
            _ => return Err("Unexpected field in row metadata repair".into()),
        }
    }
    assert_eq!(repaired_rows, [true; 2]);
    boat.tick(boat.as_ref(), &server);
    assert!(peek_row_packets().is_empty());

    let mut stale = input(22, None);
    stale.vehicle_unique_id = Some(VarLong(i64::from(hull.entity_id) + 1));
    stale
        .input_data
        .set(InputData::StartSneaking as usize, true);
    client.handle_player_auth_input(&driver, stale, &server);
    assert_mounted(hull, driver.get_entity());
    assert!(!driver.get_entity().is_sneaking());

    let teleport = CENTER.add_raw(4.0, 3.0, 0.0);
    driver.request_teleport(teleport, 0.0, 0.0);
    assert!(!driver.get_entity().has_vehicle());
    assert!(!hull.has_passengers());
    assert_eq!(driver.get_entity().pos.load(), teleport);
    assert!(
        driver
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    );

    let mut arrival = input(23, None);
    arrival.position = driver.bedrock_pos().to_f32_lossy();
    arrival
        .input_data
        .set(InputData::HandledTeleport as usize, true);
    client.handle_player_auth_input(&driver, arrival, &server);
    assert!(
        driver
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    assert!(!driver.get_entity().has_vehicle());

    let mut after_exit = input(24, None);
    after_exit.position = teleport.to_f32_lossy() + Vector3::new(4.0, 0.0, 0.0);
    after_exit
        .input_data
        .set(InputData::StartSneaking as usize, true);
    after_exit.item_stack_request = Some(inventory_request(VarInt(191)));
    driver.mining.store(true, Ordering::Relaxed);
    after_exit
        .input_data
        .set(InputData::PerformBlockActions as usize, true);
    after_exit.block_actions = Some(vec![PlayerBlockAction {
        action: PlayerActionType::AbortDestroyBlock,
        block_pos: driver.get_entity().block_pos.load(),
        face: VarInt(0),
    }]);
    let last_tick = client.input_tick.load(Ordering::Relaxed);
    client.handle_player_auth_input(&driver, after_exit, &server);
    assert!(!driver.mining.load(Ordering::Relaxed));
    assert_acknowledged(&mut packets, VarInt(191))?;
    assert_eq!(client.input_tick.load(Ordering::Relaxed), last_tick);
    assert!(!driver.get_entity().is_sneaking());
    assert_eq!(driver.get_entity().pos.load(), teleport);

    let mut on_foot = input(25, Some(InputData::StartSneaking));
    on_foot
        .input_data
        .set(InputData::ClientPredictedVehicle as usize, false);
    on_foot.vehicle_unique_id = None;
    on_foot.vehicle_rotation = None;
    on_foot.position = driver.bedrock_pos().to_f32_lossy();
    client.handle_player_auth_input(&driver, on_foot, &server);
    assert!(driver.get_entity().is_sneaking());

    driver.get_entity().set_sneaking(false);
    hull.add_passenger_silently(boat.clone(), driver.clone());
    assert_mounted(hull, driver.get_entity());
    driver.set_movement_locked(true);
    let mut locked_exit = input(26, None);
    locked_exit
        .input_data
        .set(InputData::StartSneaking as usize, true);
    client.handle_player_auth_input(&driver, locked_exit, &server);
    assert!(!driver.get_entity().has_vehicle());
    assert!(!driver.get_entity().is_sneaking());
    driver.set_movement_locked(false);

    client.clear_player();
    client.close().await;
    let observer_client = observer.client.bedrock().ok_or("Missing observer client")?;
    observer_client.clear_player();
    observer_client.close().await;
    world.level.shutdown().await;
    Ok(())
}

struct ChangeBoatMove {
    boat: Arc<BoatEntity>,
    veto: AtomicBool,
    rotate: AtomicBool,
}
impl EventRwHandler<VehicleMoveEvent> for ChangeBoatMove {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut VehicleMoveEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let hull = self.boat.get_entity();
            if event.vehicle_id == hull.entity_id {
                event.cancelled |= self.veto.load(Ordering::Relaxed);
                if self.rotate.load(Ordering::Relaxed) {
                    hull.set_rotation(35.0, 10.0);
                    hull.head_yaw.store(42.0);
                }
            }
        })
    }
}

fn read_boat_prediction_correction(
    packets: &mut BedrockQueue,
    boat: &BoatEntity,
    tick: u64,
) -> Result<f32, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        bedrock::client::CCorrectPlayerMovePrediction, codec::var_ulong::VarULong, packet::Packet,
        serial::PacketRead,
    };

    let correction = std::iter::from_fn(|| packets.try_recv().ok())
        .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
        .find_map(|(id, data)| {
            (i32::from(id) == CCorrectPlayerMovePrediction::PACKET_ID).then_some(data)
        })
        .ok_or("Missing vehicle prediction correction")?;
    let mut correction = correction.as_ref();
    assert_eq!(u8::read(&mut correction)?, 1);
    assert_eq!(
        Vector3::<f32>::read(&mut correction)?,
        boat.bedrock_pos().to_f32_lossy()
    );
    Vector3::<f32>::read(&mut correction)?;
    let hull = boat.get_entity();
    let rotation = Vector2::<f32>::read(&mut correction)?;
    let pitch = hull.pitch.load();
    let yaw = hull.yaw.load() + BEDROCK_BOAT_YAW_OFFSET;
    assert!(
        [rotation.x, rotation.y].map(f32::to_bits) == [pitch, yaw].map(f32::to_bits),
        "correction at tick {tick} must carry the committed hull rotation ({pitch}, {yaw}), got {rotation:?}"
    );
    let turn = Option::<f32>::read(&mut correction)?.ok_or("Missing vehicle turn")?;
    bool::read(&mut correction)?;
    assert_eq!(VarULong::read(&mut correction)?.0, tick);
    assert!(correction.is_empty());
    Ok(turn)
}

fn vehicle_prediction_input(
    vehicle: &dyn EntityBase,
    tick: u64,
    direction: Option<InputData>,
) -> SPlayerAuthInput {
    use pumpkin_protocol::codec::{bitset::Bitset, var_long::VarLong, var_ulong::VarULong};

    let mut input_data = Bitset::default();
    input_data.set(InputData::ClientPredictedVehicle as usize, true);
    if let Some(flag) = direction {
        input_data.set(flag as usize, true);
    }
    SPlayerAuthInput {
        pitch: 0.0,
        yaw: -35.0,
        position: vehicle.bedrock_pos().to_f32_lossy(),
        move_vec: Vector2::default(),
        head_yaw: -35.0,
        input_data,
        input_mode: 1.into(),
        play_mode: 0.into(),
        interaction_model: 0.into(),
        interact_pitch: 0.0,
        interact_yaw: 0.0,
        tick: VarULong(tick),
        delta: Vector3::default(),
        block_actions: None,
        item_interaction: None,
        item_stack_request: None,
        vehicle_rotation: Some(Vector2::new(0.0, 180.0)),
        vehicle_unique_id: Some(VarLong(i64::from(vehicle.get_entity().entity_id))),
        analog_move: Vector2::default(),
        camera_orientation: Vector3::default(),
        raw_move: Vector2::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_prediction_uses_committed_turn_after_move_callbacks() -> TestResult {
    use pumpkin_data::{meta_data_type::MetaDataType, tracked_data::boat};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    prepare_boat_pool(&world);
    let (driver, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let boat = mount_bedrock_boat(&world, &driver);
    let hull = boat.get_entity();
    let start = hull.pos.load();
    let input = |tick, direction| vehicle_prediction_input(boat.as_ref(), tick, direction);
    client.handle_player_auth_input(&driver, input(1, Some(InputData::Up)), &server);
    assert_eq!(hull.pos.load(), start);
    boat.tick(boat.as_ref(), &server);
    hull.send_dirty_entity_data();
    let pairing = hull
        .synched_data
        .get_non_default_values_for_version(&CURRENT_MC_VERSION)
        .ok_or("Missing Java metadata for a late viewer")?;
    let boolean = u8::try_from(MetaDataType::BOOLEAN.id(CURRENT_MC_VERSION))?;
    for paddle in [boat::ID_PADDLE_LEFT, boat::ID_PADDLE_RIGHT] {
        let active = [paddle.get(&CURRENT_MC_VERSION), boolean, 1];
        assert!(pairing.windows(active.len()).any(|entry| entry == active));
    }
    client.handle_player_auth_input(&driver, input(2, Some(InputData::Right)), &server);
    client.handle_player_auth_input(&driver, input(1, Some(InputData::Left)), &server);
    boat.tick(boat.as_ref(), &server);

    let correct_prediction = |packets: &mut BedrockQueue, tick, direction| {
        while packets.try_recv().is_ok() {}
        let mut mismatched_prediction = input(tick, direction);
        mismatched_prediction.position.x += 0.75;
        client.handle_player_auth_input(&driver, mismatched_prediction, &server);
        boat.tick(boat.as_ref(), &server);
        read_boat_prediction_correction(packets, &boat, tick)
    };
    let previous_turn = correct_prediction(&mut packets, 9, None)?;
    let before = hull.pos.load();
    let previous_yaw = hull.yaw.load();
    let change = Arc::new(ChangeBoatMove {
        boat: boat.clone(),
        veto: AtomicBool::new(true),
        rotate: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<VehicleMoveEvent, _>(change.clone(), EventPriority::Normal, None);
    let turn = correct_prediction(&mut packets, 15, Some(InputData::Right))?;
    assert_eq!(hull.pos.load(), before);
    assert_eq!(hull.yaw.load().to_bits(), previous_yaw.to_bits());
    assert_eq!(turn.to_bits(), previous_turn.to_bits());

    let assert_listener_rotation = || {
        assert_eq!(hull.yaw.load().to_bits(), 35.0f32.to_bits());
        assert_eq!(hull.head_yaw.load().to_bits(), 42.0f32.to_bits());
        assert_eq!(hull.pitch.load().to_bits(), 10.0f32.to_bits());
    };
    change.rotate.store(true, Ordering::Relaxed);
    let turn = correct_prediction(&mut packets, 21, Some(InputData::Left))?;
    assert_eq!(hull.pos.load(), before);
    assert_listener_rotation();
    assert_eq!(turn.to_bits(), previous_turn.to_bits());

    hull.set_rotation(previous_yaw, 0.0);
    change.veto.store(false, Ordering::Relaxed);
    let turn = correct_prediction(&mut packets, 27, Some(InputData::Right))?;
    assert_ne!(hull.pos.load(), before);
    assert_listener_rotation();
    assert!(turn > previous_turn);

    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

fn read_boat_row_time(payload: &[u8], boat_id: i32, key: u32) -> std::io::Result<Option<f32>> {
    use pumpkin_protocol::{bedrock::client::CSetActorData, codec::var_ulong::VarULong};
    use pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL;

    CSetActorData::float_field(
        payload,
        VarULong(boat_id as u64),
        CURRENT_BEDROCK_MC_PROTOCOL,
        key,
    )
}

fn read_boat_row_updates(
    packets: &mut BedrockQueue,
    boat_id: i32,
) -> std::io::Result<Vec<[Option<f32>; 2]>> {
    use pumpkin_protocol::{
        bedrock::client::{CSetActorData, set_actor_data::entity_data_key},
        packet::Packet,
    };

    let mut updates = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        let (id, payload) = crate::net::bedrock::split_raw_packet(&packet.data)
            .ok_or_else(|| std::io::Error::other("Invalid Bedrock packet header"))?;
        if i32::from(id) != CSetActorData::PACKET_ID {
            continue;
        }
        let left = read_boat_row_time(&payload, boat_id, entity_data_key::ROW_TIME_LEFT)?;
        let right = read_boat_row_time(&payload, boat_id, entity_data_key::ROW_TIME_RIGHT)?;
        if left.is_some() || right.is_some() {
            updates.push([left, right]);
        }
    }
    Ok(updates)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_row_times_are_repaired_after_the_java_driver_remounts() -> TestResult {
    use crate::entity::player::Player;
    use pumpkin_protocol::{
        bedrock::client::{CSetActorData, set_actor_data::entity_data_key},
        packet::Packet,
    };

    struct RemountDuringRowUpdate {
        boat: Arc<BoatEntity>,
        driver: Arc<Player>,
        ran: AtomicBool,
    }
    impl EventRwHandler<PacketSentEvent> for RemountDuringRowUpdate {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let hull = self.boat.get_entity();
                if event.packet_id == CSetActorData::PACKET_ID
                    && matches!(
                        read_boat_row_time(
                            &event.payload,
                            hull.entity_id,
                            entity_data_key::ROW_TIME_LEFT
                        ),
                        Ok(Some(time)) if time > 0.0
                    )
                    && !self.ran.swap(true, Ordering::Relaxed)
                {
                    hull.remove_passenger(self.driver.get_entity().entity_id);
                    assert!(hull.add_passenger_forced(self.boat.clone(), self.driver.clone()));
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (viewer, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = viewer.client.bedrock().ok_or("Missing Bedrock client")?;
    let (driver, _peer) = java_rider(&server, &world, "jeb_")?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let hull = boat.get_entity();
    let rider = driver.get_entity();
    rider.set_pos(CENTER);
    hull.add_passenger(boat.clone(), driver.clone());
    assert_mounted(hull, rider);
    let attachment = rider.riding_revision();
    let epoch = hull.vehicle_motion_epoch();
    let remount = Arc::new(RemountDuringRowUpdate {
        boat: boat.clone(),
        driver: driver.clone(),
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(remount.clone(), EventPriority::Normal, None);
    boat.set_paddles(true, false);
    boat.tick(boat.as_ref(), &server);
    assert!(remount.ran.load(Ordering::Relaxed));
    assert_mounted(hull, rider);
    assert_ne!(rider.riding_revision(), attachment);
    assert_eq!(hull.vehicle_motion_epoch(), epoch);
    assert!(read_boat_row_updates(&mut packets, hull.entity_id)?.is_empty());

    boat.set_paddles(false, false);
    boat.tick(boat.as_ref(), &server);
    let updates = read_boat_row_updates(&mut packets, hull.entity_id)?;
    let [times] = updates.as_slice() else {
        return Err(format!("Expected one row repair update, got {updates:?}").into());
    };
    assert!(
        times.map(|time| time.map(f32::to_bits)) == [Some(0.0f32.to_bits()); 2],
        "repair must reset both paddles to zero, got {times:?}"
    );

    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vetoed_bedrock_boat_rider_teleport_is_not_published_to_java() -> TestResult {
    use pumpkin_protocol::java::client::play::CEntityPositionSync;
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
    use std::{num::NonZeroU8, sync::atomic::AtomicUsize};

    struct TeleportObserver {
        veto: AtomicBool,
        entity_id: i32,
        publications: AtomicUsize,
    }

    impl EventRwHandler<VehicleExitEvent> for TeleportObserver {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut VehicleExitEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = self.veto.load(Ordering::Relaxed);
            })
        }
    }

    impl EventRwHandler<PacketSentEvent> for TeleportObserver {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.player.client.java().is_some()
                    && event.packet_id == CEntityPositionSync::to_id(CURRENT_MC_VERSION)
                    && event
                        .payload
                        .as_ref()
                        .get_var_int()
                        .is_ok_and(|id| id.0 == self.entity_id)
                {
                    self.publications.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _) = bedrock_rider(&server, &world, "Notch").await?;
    let (watcher, _peer) = java_rider(&server, &world, "Steve")?;
    let java = watcher.client.java().ok_or("Missing Java watcher")?;
    java.player.store(Arc::new(Some(watcher.clone())));
    watcher.watched_section.store(Cylindrical::new(
        watcher.get_entity().chunk_pos.load(),
        NonZeroU8::new(4).ok_or("Zero view distance")?,
    ));
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let entity = rider.get_entity();
    boat.get_entity().add_passenger(boat.clone(), rider.clone());
    assert_mounted(boat.get_entity(), entity);

    java_writer_fence(java).await?;
    let observer = Arc::new(TeleportObserver {
        veto: AtomicBool::new(true),
        entity_id: entity.entity_id,
        publications: AtomicUsize::new(0),
    });
    let plugins = &server.plugin_manager;
    plugins.register_blocking::<VehicleExitEvent, _>(observer.clone(), EventPriority::Normal, None);
    plugins.register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    let origin = entity.pos.load();
    let destination = CENTER.add_raw(4.0, 3.0, 0.0);
    EntityBase::teleport(rider.as_ref(), destination, None, None, world.clone());
    assert_mounted(boat.get_entity(), entity);
    assert_eq!(entity.pos.load(), origin);
    java_writer_fence(java).await?;
    assert_eq!(observer.publications.load(Ordering::Relaxed), 0);

    observer.veto.store(false, Ordering::Relaxed);
    EntityBase::teleport(rider.as_ref(), destination, None, None, world.clone());
    assert!(!entity.has_vehicle());
    assert_eq!(entity.pos.load(), destination);
    java_writer_fence(java).await?;
    assert_eq!(observer.publications.load(Ordering::Relaxed), 1);

    let client = rider.client.bedrock().ok_or("Missing Bedrock rider")?;
    client.clear_player();
    client.close().await;
    java.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_bedrock_boat_impulse_retries_only_the_current_position() -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::CSetActorMotion, codec::var_ulong::VarULong, packet::Packet,
        serial::PacketRead,
    };
    use std::sync::atomic::AtomicUsize;

    struct InterruptImpulse {
        boat: Arc<BoatEntity>,
        move_hull: bool,
        attempts: AtomicUsize,
    }

    impl EventRwHandler<PacketSentEvent> for InterruptImpulse {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let entity = self.boat.get_entity();
                if event.packet_id != CSetActorMotion::PACKET_ID
                    || !VarULong::read(&mut event.payload.as_ref())
                        .is_ok_and(|id| id.0 == entity.entity_id as u64)
                {
                    return;
                }
                if self.attempts.fetch_add(1, Ordering::Relaxed) < 2 {
                    if self.move_hull {
                        entity.set_pos(CENTER.add_raw(1.0, 0.0, 0.0));
                    } else {
                        event.cancelled = true;
                    }
                }
            })
        }
    }

    for move_hull in [true, false] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (watcher, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        world.add_entity_silent(boat.clone());
        let entity = boat.get_entity();
        let tracker = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Missing tracker")?;
        tracker.add_pairing(&watcher);
        while packets.try_recv().is_ok() {}
        let observer = Arc::new(InterruptImpulse {
            boat: boat.clone(),
            move_hull,
            attempts: AtomicUsize::new(0),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        let mut count_motion = || {
            std::iter::from_fn(|| packets.try_recv().ok())
                .filter(|packet| {
                    crate::net::bedrock::split_raw_packet(&packet.data).is_some_and(
                        |(id, payload)| {
                            i32::from(id) == CSetActorMotion::PACKET_ID
                                && VarULong::read(&mut payload.as_ref())
                                    .is_ok_and(|id| id.0 == entity.entity_id as u64)
                        },
                    )
                })
                .count()
        };
        entity.set_velocity(Vector3::new(1.0, 0.0, 0.0));
        assert_eq!(observer.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(count_motion(), 0);
        tracker.send_changes(&world);
        assert_eq!(count_motion(), 0);
        tracker.send_changes(&world);
        assert_eq!(count_motion(), usize::from(!move_hull));
        tracker.send_changes(&world);
        assert_eq!(count_motion(), 0);
        assert_eq!(
            observer.attempts.load(Ordering::Relaxed),
            1 + 2 * usize::from(!move_hull)
        );
        let client = watcher.client.bedrock().ok_or("Missing Bedrock watcher")?;
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn normal_spawn_rejects_an_existing_entity_uuid() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (viewer, mut packets) = bedrock_rider(&server, &world, "Viewer").await?;
    let original: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    viewer
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(original.get_entity().chunk_pos.load());
    let uuid = original.get_entity().entity_uuid;
    let original_id = original.get_entity().entity_id;
    let duplicate: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::from_uuid(
        uuid,
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let duplicate_id = duplicate.get_entity().entity_id;
    assert_ne!(original_id, duplicate_id);
    assert!(world.spawn_entity(original.clone()));
    assert!(read_bedrock_seat_metadata(&mut packets, original_id)?.spawned);
    assert!(
        world
            .entity_tracker
            .get_tracked_entity(original_id)
            .is_some()
    );
    let entity_count = world.entities.load().len();

    assert!(!world.spawn_entity(duplicate.clone()));
    assert!(
        !read_bedrock_seat_metadata(&mut packets, duplicate_id)?.spawned,
        "public spawn published the rejected actor",
    );
    assert!(!world.add_entity_silent(duplicate));
    assert!(
        !read_bedrock_seat_metadata(&mut packets, duplicate_id)?.spawned,
        "silent spawn published the rejected actor",
    );
    assert_eq!(world.entities.load().len(), entity_count);
    assert!(world.get_entity_by_id(duplicate_id).is_none());
    assert!(
        world
            .entity_tracker
            .get_tracked_entity(duplicate_id)
            .is_none()
    );
    assert!(
        world
            .get_entity_by_id(original_id)
            .is_some_and(|entity| Arc::ptr_eq(&entity, &original))
    );

    let client = viewer.client.bedrock().ok_or("Missing Bedrock viewer")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_vehicle_uuid_does_not_commit_placement() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (_, world) = vehicle_world(&folder).await?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let uuid = boat.get_entity().entity_uuid;
    let duplicate: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::from_uuid(
        uuid,
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert_ne!(
        boat.get_entity().entity_id,
        duplicate.get_entity().entity_id
    );
    assert!(
        world
            .entity_registrations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(uuid, boat.get_entity().entity_id)
            .is_none()
    );
    assert!(
        world
            .get_entity_by_id(boat.get_entity().entity_id)
            .is_none()
    );
    let mut debited = false;
    let mut debit = || {
        debited = true;
        Some(())
    };
    assert!(matches!(
        world.spawn_placed_vehicle(&duplicate, &mut debit),
        Err(super::VehiclePlacementError::UuidUnavailable)
    ));
    assert!(
        world
            .entity_registrations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&uuid)
            .is_some()
    );
    world.add_entity_silent(boat.clone());
    let id = boat.get_entity().entity_id;
    assert!(world.get_entity_by_id(id).is_some());

    let placed = world.spawn_placed_vehicle(&duplicate, debit);
    assert!(matches!(
        placed,
        Err(super::VehiclePlacementError::UuidUnavailable)
    ));
    assert!(!debited);
    assert!(
        world
            .get_entity_by_id(id)
            .is_some_and(|live| Arc::ptr_eq(&live, &boat))
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn autonomous_boat_rebounds_from_slime_after_a_partial_clip() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 5..=10 {
        for z in 5..=10 {
            let block = if x <= 7 {
                &Block::SLIME_BLOCK
            } else {
                &Block::STONE
            };
            chunk.set_block_absolute_y(x, 63, z, block.default_state.id);
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    for (x, y, initial_y, rebound) in [
        (6.5, 64.0, 0.0, 0.0),
        (6.5, 64.125, -0.2, 0.208_666_669_776_042_3),
        (9.5, 64.125, -0.2, 0.0),
    ] {
        let position = Vector3::new(x, y, 8.5);
        let boat = BoatEntity::new(Entity::new(world.clone(), position, &EntityType::OAK_BOAT));
        let entity = boat.get_entity();
        entity.velocity.store(Vector3::new(0.0, initial_y, 0.0));

        boat.tick(&boat, &server);

        assert_eq!(entity.pos.load(), Vector3::new(x, 64.0, 8.5));
        assert!((entity.velocity.load().y - rebound).abs() < 1.0e-12);
        assert!(entity.on_ground.load(Ordering::Relaxed));
    }
    world.level.shutdown().await;
    Ok(())
}

#[derive(Debug, PartialEq)]
enum BounceObservation {
    Sound(Vector3<i32>),
    Event(Vector3<f64>),
}

struct BounceObservations {
    boat: Arc<BoatEntity>,
    trace: Mutex<Vec<BounceObservation>>,
    teleport: AtomicBool,
}

impl EventRwHandler<GenericGameEvent> for BounceObservations {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            if event.event_key == GameEvent::Bounce.name() {
                let boat = self.boat.get_entity();
                self.trace
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(BounceObservation::Event(boat.velocity.load()));
                if self.teleport.load(Ordering::Relaxed) {
                    boat.velocity.store(Vector3::new(0.0, 0.125, 0.0));
                    self.boat
                        .teleport(boat.pos.load(), None, None, boat.world.load_full());
                }
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for BounceObservations {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            let mut payload = event.payload.as_ref();
            if event.packet_id == CSoundEffect::to_id(CURRENT_MC_VERSION)
                && payload
                    .get_var_int()
                    .is_ok_and(|id| id.0 == Sound::BlockShelfMushroomBounce as i32 + 1)
                && payload.get_var_int().is_ok()
                && let (Ok(x), Ok(y), Ok(z)) = (
                    payload.get_i32_be(),
                    payload.get_i32_be(),
                    payload.get_i32_be(),
                )
            {
                self.trace
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(BounceObservation::Sound(Vector3::new(x, y, z)));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_bounce_sends_shelf_sound_and_respects_teleport_during_game_event() -> TestResult {
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    let shelf = Block::SHELF_MUSHROOM.default_state;
    chunk.set_block_absolute_y(8, 63, 8, shelf.id);
    chunk.set_block_absolute_y(9, 64, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let surface = 63.0
        + shelf
            .get_block_collision_shapes_at(&BlockPos::new(8, 63, 8))
            .map(|shape| shape.max.y)
            .reduce(f64::max)
            .ok_or("Shelf mushroom has no top collision surface")?;
    let (watcher, _peer) = java_rider(&server, &world, "Notch")?;
    watcher.get_entity().set_pos(CENTER.add_raw(3.0, 0.0, 0.0));
    let client = watcher.client.java().ok_or("Missing Java watcher")?;
    client.player.store(Arc::new(Some(watcher.clone())));
    let start = Vector3::new(8.25, surface + 0.125, 8.5);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        start,
        &EntityType::OAK_BOAT,
    )));
    let observed = Arc::new(BounceObservations {
        boat: boat.clone(),
        trace: Mutex::default(),
        teleport: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observed.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observed.clone(), EventPriority::Normal, None);
    let entity = boat.get_entity();
    let air_friction = f64::from(0.9f32);
    let impact = Vector3::new(
        0.2 * air_friction,
        -0.2 - boat.get_gravity(),
        0.1 * air_friction,
    );
    for (teleport, expected_rebound) in [(false, 0.156_500_006_218_751_3), (true, 0.125)] {
        observed.teleport.store(teleport, Ordering::Relaxed);
        entity.set_pos(start);
        entity.velocity.store(Vector3::new(0.2, -0.2, 0.1));
        entity.sync_position.store(false, Ordering::Relaxed);

        boat.tick(boat.as_ref(), &server);

        assert_eq!(entity.pos.load().y, surface);
        assert!(entity.horizontal_collision.load(Ordering::Relaxed));
        assert_eq!(entity.velocity.load().x, 0.0);
        assert_eq!(entity.sync_position.load(Ordering::Relaxed), !teleport);
        let rebound = entity.velocity.load().y;
        assert!((rebound - expected_rebound).abs() < 1.0e-9, "{rebound}");
        java_writer_fence(client).await?;
        let trace = std::mem::take(
            &mut *observed
                .trace
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        // Java sound callbacks run on the writer. Only the synchronous game event
        // is guaranteed to observe the velocity before restitution.
        assert_eq!(trace.len(), 2);
        assert!(trace.contains(&BounceObservation::Sound(Vector3::new(68, 508, 68))));
        assert!(trace.contains(&BounceObservation::Event(impact)));
    }
    client.player.store(Arc::new(None));
    client.close();
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_surface_column_launches_and_ejects_on_tick_sixty() -> TestResult {
    use crate::world::entity_islands::{EntityReach, resolve};
    use pumpkin_data::block_properties::BubbleColumnLikeProperties;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 7..=9 {
        for z in 7..=9 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
            chunk.set_block_absolute_y(x, 64, z, Block::WATER.default_state.id);
        }
    }
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let start = Vector3::new(8.5, 64.45, 8.5);
    for drag_down in [false, true] {
        let column =
            BubbleColumnLikeProperties { r#drag: drag_down }.to_state_id(&Block::BUBBLE_COLUMN);
        chunk.set_block_absolute_y(8, 64, 8, column);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            start,
            &EntityType::OAK_BOAT,
        )));
        let rider = PigEntity::new(Entity::new(world.clone(), start, &EntityType::PIG));
        let entity = boat.get_entity();
        entity.add_passenger(boat.clone(), rider.clone());
        assert!(rider.get_entity().has_vehicle());
        for _ in 0..59 {
            boat.tick(boat.as_ref(), &server);
            assert!(entity.velocity.load().y.abs() < 0.2);
            assert!(rider.get_entity().has_vehicle());
        }
        let config = pumpkin_config::world::EntityIslandsConfig {
            unaudited_reach: 0.0,
            knockback_reach: 0.0,
        };
        assert!(resolve(vec![EntityReach::of(boat.as_ref(), &config)], &config).is_none());
        boat.tick(boat.as_ref(), &server);
        if drag_down {
            assert!(entity.velocity.load().y < -0.65);
            assert!(!rider.get_entity().has_vehicle());
            assert!(!entity.has_passengers());
        } else {
            assert_eq!(entity.velocity.load(), Vector3::new(0.0, 0.6, 0.0));
            assert!(rider.get_entity().has_vehicle());
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "Exercise both launch outcomes with the real tracking and packet observer in one fixture"
)]
async fn boat_launch_reaches_the_writer_once_and_preserves_a_later_teleport() -> TestResult {
    use crate::plugin::server::packet::PacketSentEvent;
    use pumpkin_data::{
        block_properties::BubbleColumnLikeProperties, entity::EntityStatus,
        packet::CURRENT_MC_VERSION,
    };
    use pumpkin_protocol::{java::client::play::CEntityStatus, packet::MultiVersionJavaPacket};
    use std::sync::Mutex;

    struct ObserveLaunch {
        boat: Arc<BoatEntity>,
        teleport: bool,
        observed: Mutex<Vec<f64>>,
        tick_complete: tokio::sync::Notify,
    }
    impl EventRwHandler<PacketSentEvent> for ObserveLaunch {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                let entity = self.boat.get_entity();
                if event.packet_id != CEntityStatus::to_id(CURRENT_MC_VERSION)
                    || event
                        .payload
                        .get(..4)
                        .is_none_or(|id| id != entity.entity_id.to_be_bytes())
                    || event.payload.get(4) != Some(&(EntityStatus::BoatLaunch as u8))
                {
                    return;
                }
                self.tick_complete.notified().await;
                self.observed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(entity.velocity.load().y);
                if self.teleport {
                    self.boat.teleport(
                        entity.pos.load(),
                        Some(90.0),
                        None,
                        entity.world.load_full(),
                    );
                }
            })
        }
    }

    for teleport in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let chunk_pos = Vector2::new(0, 0);
        let chunk = ChunkData::empty_sync(0, 0);
        for x in 7..=9 {
            for z in 7..=9 {
                chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
                chunk.set_block_absolute_y(x, 64, z, Block::WATER.default_state.id);
            }
        }
        let column =
            BubbleColumnLikeProperties { r#drag: false }.to_state_id(&Block::BUBBLE_COLUMN);
        chunk.set_block_absolute_y(8, 64, 8, column);
        world.level.loaded_chunks.insert(chunk_pos, chunk);
        let (watcher, _peer) = java_rider(&server, &world, "Notch")?;
        let client = watcher.client.java().ok_or("Missing Java watcher")?;
        client.player.store(Arc::new(Some(watcher.clone())));
        watcher.get_entity().set_pos(CENTER.add_raw(3.0, 0.0, 0.0));
        watch_vehicle_chunk(&watcher)?;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(0.0, 0.45, 0.0),
            &EntityType::OAK_BOAT,
        )));
        world.spawn_entity(boat.clone());
        let observed = Arc::new(ObserveLaunch {
            boat: boat.clone(),
            teleport,
            observed: Mutex::default(),
            tick_complete: tokio::sync::Notify::new(),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observed.clone(), EventPriority::Normal, None);
        for _ in 0..60 {
            boat.tick(boat.as_ref(), &server);
        }
        observed.tick_complete.notify_one();
        java_writer_fence(client).await?;
        let observed_velocity = {
            let velocities = observed
                .observed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert_eq!(velocities.len(), 1);
            velocities[0]
        };
        assert_eq!(observed_velocity.to_bits(), 0.6f64.to_bits());
        if teleport {
            assert_eq!(boat.get_entity().yaw.load(), 90.0);
        }
        assert_eq!(
            boat.get_entity().velocity.load().y.to_bits(),
            0.6f64.to_bits()
        );
        client.player.store(Arc::new(None));
        client.close();
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_rider_receives_the_surface_column_event_on_tick_sixty() -> TestResult {
    use pumpkin_data::block_properties::BubbleColumnLikeProperties;
    use pumpkin_protocol::java::client::play::CKeepAlive;

    for drag_down in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let chunk_pos = Vector2::new(0, 0);
        let chunk = ChunkData::empty_sync(0, 0);
        for x in 7..=9 {
            for z in 7..=9 {
                chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
                chunk.set_block_absolute_y(x, 64, z, Block::WATER.default_state.id);
            }
        }
        let column =
            BubbleColumnLikeProperties { r#drag: drag_down }.to_state_id(&Block::BUBBLE_COLUMN);
        chunk.set_block_absolute_y(8, 64, 8, column);
        world.level.loaded_chunks.insert(chunk_pos, chunk);

        let (rider, peer) = java_rider(&server, &world, "Notch")?;
        let client = rider.client.java().ok_or("Missing Java client")?;
        let start = CENTER.add_raw(0.0, 0.45, 0.0);
        rider.get_entity().set_pos(start);
        watch_vehicle_chunk(&rider)?;
        let boat = mounted_java_boat(&world, &rider, start);
        let entity = boat.get_entity();
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Boat is not tracked")?;
        assert!(tracked.is_seen_by(&rider.gameprofile.id));
        assert_eq!(
            boat.get_controlling_passenger()
                .map(|passenger| passenger.get_entity().entity_id),
            Some(rider.entity_id())
        );

        for _ in 0..59 {
            boat.tick(boat.as_ref(), &server);
            assert!(rider.get_entity().has_vehicle());
            assert_eq!(entity.pos.load(), start);
            assert_eq!(entity.velocity.load(), Vector3::default());
        }
        assert!(client.try_send_packet(&CKeepAlive::new(59)));
        boat.tick(boat.as_ref(), &server);
        if drag_down {
            assert!(!rider.get_entity().has_vehicle());
            assert!(!entity.has_passengers());
            assert_eq!(entity.velocity.load(), Vector3::new(0.0, -0.7, 0.0));
        } else {
            assert_mounted(entity, rider.get_entity());
            assert_eq!(entity.velocity.load(), Vector3::default());
        }
        assert!(client.try_send_packet(&CKeepAlive::new(60)));
        boat.tick(boat.as_ref(), &server);
        assert!(client.try_send_packet(&CKeepAlive::new(61)));

        assert_surface_column_packets(peer, entity.entity_id, drag_down).await?;
        client.close();
        world.level.shutdown().await;
    }
    Ok(())
}

async fn assert_surface_column_packets(
    peer: tokio::io::DuplexStream,
    entity_id: i32,
    drag_down: bool,
) -> TestResult {
    use pumpkin_data::{entity::EntityStatus, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        java::{
            client::play::{CEntityStatus, CKeepAlive, CSetPassengers},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
        ser::NetworkReadExt,
    };

    #[derive(Debug, PartialEq, Eq)]
    enum Observation {
        Passengers(i32),
        Status(i8),
    }

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    for tick in [59, 60, 61] {
        let observed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut observed = Vec::new();
            loop {
                let packet = decoder.get_raw_packet().await?;
                let mut payload = packet.payload.as_ref();
                if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                    assert_eq!(payload.get_i64_be()?, tick);
                    return Ok::<_, Box<dyn std::error::Error>>(observed);
                }
                if packet.id == CSetPassengers::to_id(CURRENT_MC_VERSION)
                    && payload.get_var_int()?.0 == entity_id
                {
                    observed.push(Observation::Passengers(payload.get_var_int()?.0));
                }
                if packet.id == CEntityStatus::to_id(CURRENT_MC_VERSION)
                    && payload.get_i32_be()? == entity_id
                {
                    observed.push(Observation::Status(payload.get_i8()?));
                }
            }
        })
        .await??;
        if tick != 60 {
            assert!(observed.is_empty(), "unexpected boat event at tick {tick}");
        } else if drag_down {
            assert_eq!(
                observed,
                [
                    Observation::Passengers(0),
                    Observation::Status(EntityStatus::BoatSink as i8),
                ]
            );
        } else {
            assert_eq!(
                observed,
                [Observation::Status(EntityStatus::BoatLaunch as i8)]
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_ejects_after_sixty_consecutive_submerged_ticks() -> TestResult {
    struct DrainOnExit(Arc<World>);

    impl EventRwHandler<VehicleExitEvent> for DrainOnExit {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut VehicleExitEvent,
        ) -> BoxFuture<'a, ()> {
            use pumpkin_util::math::position::BlockPos;
            use pumpkin_world::world::BlockFlags;

            Box::pin(async move {
                for x in 7..=9 {
                    for z in 7..=9 {
                        for y in 64..=65 {
                            self.0.set_block_state(
                                &BlockPos::new(x, y, z),
                                Block::AIR.default_state.id,
                                BlockFlags::NOTIFY_LISTENERS,
                            );
                        }
                    }
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 7..=9 {
        for z in 7..=9 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
            for y in 64..=65 {
                chunk.set_block_absolute_y(x, y, z, Block::WATER.default_state.id);
            }
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let start = Vector3::new(8.5, 64.1, 8.5);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        start,
        &EntityType::OAK_BOAT,
    )));
    let rider = PigEntity::new(Entity::new(world.clone(), start, &EntityType::PIG));
    let entity = boat.get_entity();
    assert!(!entity.add_passenger(boat.clone(), rider.clone()));
    assert!(!rider.get_entity().has_vehicle());
    assert!(entity.add_passenger_forced(boat.clone(), rider.clone()));
    let dive = || {
        entity.set_pos(start);
        entity.velocity.store(Vector3::default());
        for _ in 0..59 {
            boat.tick(boat.as_ref(), &server);
            assert!(rider.get_entity().has_vehicle());
        }
    };
    dive();
    entity.set_pos(Vector3::new(8.5, 65.75, 8.5));
    entity.velocity.store(Vector3::default());
    boat.tick(boat.as_ref(), &server);
    assert!(rider.get_entity().has_vehicle());
    dive();
    assert!(entity.touching_water.load(Ordering::Relaxed));

    server
        .plugin_manager
        .register_blocking::<VehicleExitEvent, _>(
            Arc::new(DrainOnExit(world.clone())),
            EventPriority::Normal,
            None,
        );
    entity.set_pos(start);
    entity.velocity.store(Vector3::new(0.1, 0.0, 0.0));
    boat.tick(boat.as_ref(), &server);
    assert!(!rider.get_entity().has_vehicle());
    assert!(!entity.has_passengers());
    // Ejection drains the water, but this tick still uses underwater friction.
    assert!((entity.velocity.load().x - 0.1 * f64::from(0.45f32)).abs() < 1e-8);
    boat.tick(boat.as_ref(), &server);
    assert!(!entity.touching_water.load(Ordering::Relaxed));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_move_listener_can_replace_boat_movement_with_a_same_position_teleport()
-> TestResult {
    use crate::plugin::api::events::vehicle::vehicle_move::VehicleMoveEvent;

    struct TeleportBoat(Arc<BoatEntity>, AtomicBool);

    impl EventRwHandler<VehicleMoveEvent> for TeleportBoat {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut VehicleMoveEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                let entity = self.0.get_entity();
                if event.vehicle_id == entity.entity_id && !self.1.swap(true, Ordering::Relaxed) {
                    self.0.teleport(
                        entity.pos.load(),
                        Some(90.0),
                        None,
                        entity.world.load_full(),
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let entity = boat.get_entity();
    let movement = Vector3::new(0.25, 0.0, 0.0);
    entity.record_vehicle_movement(CENTER - movement, movement, movement);
    assert!(entity.vehicle_block_effect_reach() > 0.0);
    let listener = Arc::new(TeleportBoat(boat.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<VehicleMoveEvent, _>(listener.clone(), EventPriority::Normal, None);

    boat.tick(boat.as_ref(), &server);

    assert!(listener.1.load(Ordering::Relaxed));
    assert_eq!(entity.pos.load(), CENTER);
    assert_eq!(entity.yaw.load(), 90.0);
    assert_eq!(entity.vehicle_block_effect_reach(), 0.0);
    boat.tick(boat.as_ref(), &server);
    assert!(entity.pos.load().y < CENTER.y);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_rejections_reset_the_shulker_face_on_cooldown_and_at_capacity() -> TestResult {
    use crate::entity::mob::shulker::ShulkerEntity;
    use pumpkin_data::BlockDirection;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let shulker = ShulkerEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(0.5, 0.0, 0.0),
        &EntityType::SHULKER,
    ));
    boat.get_entity().set_has_no_gravity(true);
    assert!(world.spawn_entity(boat.clone()));
    assert!(world.spawn_entity(shulker.clone()));
    shulker.set_attach_face(BlockDirection::East);
    shulker
        .get_entity()
        .riding_cooldown
        .store(10, Ordering::Relaxed);
    assert_eq!(shulker.get_attach_face(), BlockDirection::East);

    boat.tick(boat.as_ref(), &server);

    assert_eq!(shulker.get_attach_face(), BlockDirection::Down);
    assert!(!boat.is_vehicle());
    assert!(!shulker.is_passenger());

    shulker
        .get_entity()
        .riding_cooldown
        .store(0, Ordering::Relaxed);
    for _ in 0..2 {
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        assert!(world.spawn_entity(pig.clone()));
        assert!(boat.get_entity().add_passenger(boat.clone(), pig));
    }
    shulker.set_attach_face(BlockDirection::East);
    assert!(
        !boat
            .get_entity()
            .add_passenger(boat.clone(), shulker.clone())
    );
    assert_eq!(shulker.get_attach_face(), BlockDirection::Down);
    assert!(!shulker.is_passenger());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn loading_a_saved_boat_resets_the_shulker_passenger_face() -> TestResult {
    use crate::entity::{mob::shulker::ShulkerEntity, r#type::load_entity};
    use pumpkin_data::BlockDirection;
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

    let folder = tempfile::tempdir()?;
    let (_, world) = vehicle_world(&folder).await?;
    let mut shulker_data = NbtCompound::new();
    shulker_data.put_string("id", "minecraft:shulker".to_owned());
    shulker_data.put_byte("AttachFace", BlockDirection::East as i8);
    let unmounted = load_entity(&EntityType::SHULKER, CENTER, &shulker_data, &world);
    let shulker = unmounted
        .cast_any()
        .downcast_ref::<ShulkerEntity>()
        .ok_or("Missing standalone shulker")?;
    assert_eq!(shulker.get_attach_face(), BlockDirection::East);

    let mut boat_data = NbtCompound::new();
    boat_data.put_list("Passengers", vec![NbtTag::Compound(shulker_data)]);
    let boat = load_entity(&EntityType::OAK_BOAT, CENTER, &boat_data, &world);
    let passenger = boat
        .get_entity()
        .passengers
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .first()
        .cloned()
        .ok_or("The saved shulker was not attached")?;
    let shulker = passenger
        .cast_any()
        .downcast_ref::<ShulkerEntity>()
        .ok_or("Missing restored shulker")?;
    assert_eq!(shulker.get_attach_face(), BlockDirection::Down);
    assert_mounted(boat.get_entity(), shulker.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_pickup_rechecks_collision_team_after_mount_callback() -> TestResult {
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;
    use crate::world::scoreboard::{CollisionRule, NameTagVisibility, Team};
    use pumpkin_util::text::{TextComponent, color::NamedColor};

    struct DisableContact {
        world: Arc<super::World>,
        team: Team,
        rider: i32,
        seen: AtomicBool,
    }

    impl EventRwHandler<EntityMountEvent> for DisableContact {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_id == self.rider && !self.seen.swap(true, Ordering::Relaxed) {
                    let mut no_contact = self.team.clone();
                    no_contact.collision_rule = CollisionRule::Never;
                    self.world
                        .scoreboard
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .update_team(&self.world, no_contact);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(0.5, 0.0, 0.0),
        &EntityType::PIG,
    ));
    boat.get_entity().set_has_no_gravity(true);
    assert!(world.spawn_entity(boat.clone()));
    assert!(world.spawn_entity(pig.clone()));

    let team = Team {
        name: "pickup".into(),
        display_name: TextComponent::text("Pickup"),
        options: 0,
        nametag_visibility: NameTagVisibility::Always,
        death_message_visibility: NameTagVisibility::Always,
        collision_rule: CollisionRule::Always,
        color: Some(NamedColor::White),
        player_prefix: TextComponent::empty(),
        player_suffix: TextComponent::empty(),
        players: vec![pig.get_scoreboard_name()],
    };
    world
        .scoreboard
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .add_team(&world, team.clone());
    let listener = Arc::new(DisableContact {
        world: world.clone(),
        team: team.clone(),
        rider: pig.get_entity().entity_id,
        seen: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(listener.clone(), EventPriority::Normal, None);

    boat.tick(boat.as_ref(), &server);
    assert!(listener.seen.load(Ordering::Relaxed));
    assert!(!boat.get_entity().has_passengers());
    assert!(!pig.get_entity().has_vehicle());

    world
        .scoreboard
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update_team(&world, team);
    boat.tick(boat.as_ref(), &server);
    assert_mounted(boat.get_entity(), pig.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_enter_relocation_discards_the_old_boat_pickup_contacts() -> TestResult {
    use crate::plugin::api::events::vehicle::vehicle_enter::VehicleEnterEvent;
    use std::sync::atomic::AtomicUsize;

    struct RelocateOnEnter(Arc<BoatEntity>, AtomicUsize);
    impl EventRwHandler<VehicleEnterEvent> for RelocateOnEnter {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut VehicleEnterEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                let entity = self.0.get_entity();
                if event.vehicle_id == entity.entity_id
                    && self.1.fetch_add(1, Ordering::Relaxed) == 0
                {
                    self.0.teleport(
                        CENTER.add_raw(4.0, 0.0, 0.0),
                        None,
                        None,
                        entity.world.load_full(),
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    boat.get_entity().set_has_no_gravity(true);
    world.spawn_entity(boat.clone());
    let pigs = [-0.5, 0.5].map(|x| {
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(x, 0.0, 0.0),
            &EntityType::PIG,
        ));
        world.spawn_entity(pig.clone());
        pig
    });
    let listener = Arc::new(RelocateOnEnter(boat.clone(), AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<VehicleEnterEvent, _>(listener.clone(), EventPriority::Normal, None);
    for _ in 0..2 {
        boat.tick(boat.as_ref(), &server);
        assert_eq!(listener.1.load(Ordering::Relaxed), 1);
        assert_eq!(boat.get_entity().pos.load(), CENTER.add_raw(4.0, 0.0, 0.0));
        assert!(!boat.get_entity().has_passengers());
        assert!(pigs.iter().all(|pig| !pig.is_passenger()));
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_move_listener_can_block_a_previously_clear_boat_surface_snap() -> TestResult {
    assert_surface_snap_rechecks_listener_changes(SurfaceChange::Obstruct).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_discards_a_stale_surface_snap_after_water_is_drained() -> TestResult {
    assert_surface_snap_rechecks_listener_changes(SurfaceChange::Drain).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_retries_entry_after_a_listener_lowers_the_water_surface() -> TestResult {
    assert_surface_snap_rechecks_listener_changes(SurfaceChange::Lower).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_retries_entry_after_a_move_listener_vetoes_the_snap() -> TestResult {
    assert_surface_snap_rechecks_listener_changes(SurfaceChange::VetoOnce).await
}

#[derive(Clone, Copy)]
enum SurfaceChange {
    VetoOnce,
    Obstruct,
    Drain,
    Lower,
}

struct ChangeSurface {
    world: Arc<World>,
    fired: AtomicBool,
    change: SurfaceChange,
}

impl EventRwHandler<VehicleMoveEvent> for ChangeSurface {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut VehicleMoveEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::world::BlockFlags;

        Box::pin(async {
            if event.to.y - event.from.y > 1.0 {
                match self.change {
                    SurfaceChange::VetoOnce => {
                        event.cancelled = !self.fired.load(Ordering::Relaxed);
                    }
                    SurfaceChange::Obstruct => {
                        self.world.set_block_state(
                            &BlockPos::new(8, 65, 8),
                            Block::STONE.default_state.id,
                            BlockFlags::NOTIFY_LISTENERS,
                        );
                    }
                    SurfaceChange::Drain | SurfaceChange::Lower => {
                        let bottom = if matches!(self.change, SurfaceChange::Drain) {
                            64
                        } else {
                            65
                        };
                        for x in 7..=9 {
                            for z in 7..=9 {
                                for y in bottom..=65 {
                                    self.world.set_block_state(
                                        &BlockPos::new(x, y, z),
                                        Block::AIR.default_state.id,
                                        BlockFlags::NOTIFY_LISTENERS,
                                    );
                                }
                            }
                        }
                    }
                }
                self.fired.store(true, Ordering::Relaxed);
            }
        })
    }
}

async fn assert_surface_snap_rechecks_listener_changes(change: SurfaceChange) -> TestResult {
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let boat = BoatEntity::new(Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT));
    let entity = boat.get_entity();
    entity.set_has_no_gravity(true);
    // Establish the previous airborne state through the normal tick with an empty chunk.
    boat.tick(&boat, &server);
    assert_eq!(entity.pos.load(), CENTER);
    for x in 7..=9 {
        for z in 7..=9 {
            for y in 64..=65 {
                chunk.set_block_absolute_y(x, y, z, Block::WATER.default_state.id);
            }
        }
    }
    let falling = Vector3::new(0.0, -0.25, 0.0);
    entity.velocity.store(falling);
    let listener = Arc::new(ChangeSurface {
        world: world.clone(),
        fired: AtomicBool::new(false),
        change,
    });
    server
        .plugin_manager
        .register_blocking::<VehicleMoveEvent, _>(listener.clone(), EventPriority::Normal, None);

    boat.tick(&boat, &server);

    assert!(listener.fired.load(Ordering::Relaxed));
    assert_eq!(entity.pos.load(), CENTER);
    assert!(world.no_vehicle_collision(&boat, entity.bounding_box.load()));
    match change {
        SurfaceChange::VetoOnce => {
            assert_eq!(entity.velocity.load(), Vector3::default());
            boat.tick(&boat, &server);
            assert!(entity.pos.load().y > CENTER.y + 1.0);
        }
        SurfaceChange::Obstruct => {}
        SurfaceChange::Drain => {
            assert_eq!(entity.velocity.load(), falling);
            boat.tick(&boat, &server);
            assert_eq!(entity.pos.load(), CENTER + falling);
        }
        SurfaceChange::Lower => {
            assert_eq!(entity.velocity.load(), falling);
            let lower_water = BlockPos::new(8, 64, 8);
            let upper_air = BlockPos::new(8, 65, 8);
            assert_eq!(world.get_block(&lower_water).id, Block::WATER.id);
            assert_eq!(world.get_block(&upper_air).id, Block::AIR.id);
            let (fluid, state) = world.get_fluid_and_fluid_state(&lower_water);
            let source_height = 8.0f32 / 9.0;
            assert!(state.is_source);
            assert_eq!(
                world.get_fluid_height(&lower_water, fluid, &state),
                source_height
            );
            let surface = 64.0f32 + source_height;
            let bounds = entity.bounding_box.load();
            assert!(bounds.max.y + 0.001 < f64::from(surface));
            let position = Vector3::new(CENTER.x, f64::from(surface - 0.5625) + 0.101, CENTER.z);
            assert!(world.no_vehicle_collision(&boat, bounds.shift(position - CENTER)));

            boat.tick(&boat, &server);

            assert_eq!(entity.pos.load(), position);
            assert_eq!(entity.velocity.load(), Vector3::default());
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn boat_dismount_uses_the_rider_heading() -> TestResult {
    use crate::entity::{ai::test_support::world, passive::snow_golem::SnowGolemEntity};

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    for x in 6..=10 {
        for z in 6..=10 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
        }
    }

    let center = Vector3::new(8.5, 64.0, 8.5);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        center,
        &EntityType::OAK_BOAT,
    )));
    let rider = SnowGolemEntity::new(Entity::new(world.clone(), center, &EntityType::SNOW_GOLEM));
    boat.get_entity().add_passenger(boat.clone(), rider.clone());
    assert!(rider.get_entity().has_vehicle());
    boat.get_entity()
        .remove_passenger(rider.get_entity().entity_id);
    let boat_exit = rider.get_entity().pos.load();
    assert!(!rider.get_entity().has_vehicle());
    assert_eq!(boat_exit.x, center.x);
    assert_eq!(boat_exit.y, center.y);
    assert!(boat_exit.z > 9.5, "boat exit was {boat_exit:?}");

    world.level.shutdown().await;
    Ok(())
}

struct ReplaceBoat(AtomicBool);
impl EventRwHandler<PlayerInteractEvent> for ReplaceBoat {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.0.swap(true, Ordering::Relaxed) {
                event
                    .player
                    .inventory()
                    .set_held_item(pumpkin_data::item_stack::ItemStack::new(
                        1,
                        &pumpkin_data::item::Item::STICK,
                    ));
            }
        })
    }
}

const BOAT_PLACEMENT_OFFSET: Vector3<f64> = Vector3::new(8.9, 64.0, 7.0);

fn boat_placement_platform(world: &World) -> Arc<ChunkData> {
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    chunk
}

fn boat_placement_actors(world: &World) -> Vec<Arc<dyn EntityBase>> {
    world
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().entity_type == &EntityType::OAK_BOAT)
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_checks_fences_rooted_below_the_hull() -> TestResult {
    use pumpkin_data::{
        data_component_impl::BlocksAttacksImpl, item::Item, item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_protocol::java::server::play::SUseItem;
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    chunk.set_block_absolute_y(9, 63, 8, Block::OAK_FENCE.default_state.id);
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let mut stack = ItemStack::new(1, &Item::OAK_BOAT);
    stack.set_data_component(BlocksAttacksImpl::DEFAULT);
    player.inventory.set_stack_in_hand(Hand::Right, stack);
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id));

    let client = player.client.java().ok_or("Java client")?;
    let air_use = |sequence: i32, pitch| {
        client.handle_use_item(
            &player,
            &SUseItem {
                hand: 0.into(),
                sequence: sequence.into(),
                yaw: 0.0,
                pitch,
            },
            &server,
        );
    };
    let rejects_placement = || {
        assert!(boat_placement_actors(&world).is_empty());
        assert_eq!(uses(), 0);
        assert_eq!(player.inventory().held_item().item, &Item::OAK_BOAT);
    };
    air_use(0, 45.0);
    rejects_placement();
    chunk.set_block_absolute_y(9, 63, 8, Block::AIR.default_state.id);

    player.get_entity().set_pos(Vector3::new(8.9, 64.0, 8.5));
    air_use(1, 90.0);
    rejects_placement();
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let (blocker, _blocker_peer) = java_rider(&server, &world, "jeb_")?;
    blocker.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    air_use(2, 45.0);
    rejects_placement();
    blocker.get_entity().set_pos(CENTER.add_raw(8.0, 0.0, 0.0));

    let listener = Arc::new(ReplaceBoat(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(listener.clone(), EventPriority::Normal, None);
    air_use(3, 45.0);
    assert!(listener.0.load(Ordering::Relaxed));
    assert!(boat_placement_actors(&world).is_empty());
    assert_eq!(uses(), 0);
    assert_eq!(player.inventory().held_item().item, &Item::STICK);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::OAK_BOAT));
    air_use(4, 45.0);
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert_eq!(uses(), 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_applies_placer_yaw_and_materializes_fresh_remainders() -> TestResult {
    use pumpkin_data::{
        data_component_impl::{EntityDataImpl, UseRemainderImpl},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_protocol::java::server::play::{SUseItem, SUseItemOn};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let client = player.client.java().ok_or("Java client")?;
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id));

    let mut placing = ItemStack::new(1, &Item::OAK_BOAT);
    let template = ItemStack::new(1, &Item::STICK);
    placing.set_data_component(UseRemainderImpl {
        remainder: Some(template.clone()),
    });
    let mut nbt = NbtCompound::new();
    nbt.put_list("Rotation", vec![NbtTag::Float(70.0), NbtTag::Float(27.0)]);
    placing.set_data_component(EntityDataImpl {
        entity_type: Some(&EntityType::OAK_BOAT),
        nbt: Some(nbt),
    });
    player.inventory().set_held_item(placing.clone());
    client.handle_use_item_on(
        &player,
        &SUseItemOn {
            hand: 0.into(),
            position: pumpkin_util::math::position::BlockPos::new(8, 63, 8),
            face: 1.into(),
            cursor_pos: Vector3::new(0.9, 1.0, 0.5),
            inside_block: false,
            is_against_world_border: false,
            sequence: 1.into(),
        },
        &server,
    )?;
    assert_eq!(uses(), 0);
    let placer_yaw = 12.0;
    let mut prior_remainder = template.uid;
    for (sequence, expected_uses) in [(2i32, 1), (3, 2)] {
        player.inventory().set_held_item(placing.clone());
        client.handle_use_item(
            &player,
            &SUseItem {
                hand: 0.into(),
                sequence: sequence.into(),
                yaw: placer_yaw,
                pitch: 45.0,
            },
            &server,
        );
        let boats = boat_placement_actors(&world);
        assert_eq!(boats.len(), 1);
        let boat = boats.first().ok_or("Placed boat")?;
        assert_eq!(boat.get_entity().yaw.load(), placer_yaw);
        assert_eq!(boat.get_entity().pitch.load(), 27.0);
        assert_eq!(uses(), expected_uses);
        let remainder = player.inventory().held_item();
        assert_eq!(remainder.item, &Item::STICK);
        assert_ne!(remainder.uid, prior_remainder);
        prior_remainder = remainder.uid;
        world.remove_entity(boat.as_ref());
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_driven_boat_vehicle_pushes_nearby_mobs_and_bedrock_players() -> TestResult {
    use crate::entity::passive::cow::CowEntity;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        CENTER.add_raw(1.25, 0.0, 0.0),
        &EntityType::COW,
    ));
    world.spawn_entity(cow.clone());
    let (neighbor, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    neighbor
        .get_entity()
        .set_pos(CENTER.add_raw(-1.1, 0.0, 0.0));
    let hull = boat.get_entity().bounding_box.load();
    for target in [cow.get_entity(), neighbor.get_entity()] {
        assert!(!hull.intersects(&target.bounding_box.load()));
        assert_eq!(target.velocity.load(), Vector3::default());
    }

    boat.tick(boat.as_ref(), &server);
    assert!(cow.get_entity().velocity.load().x > 0.0);
    assert!(!cow.get_entity().has_vehicle());
    assert!(neighbor.get_entity().push_impulse.load().x < 0.0);
    assert_eq!(boat.get_entity().velocity.load(), Vector3::default());
    let client = neighbor.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_vehicle_visits_an_accepted_bent_path_in_the_first_effect_pass() -> TestResult {
    use crate::block::{
        BlockBehaviour, BlockMetadata, OnEntityCollisionArgs, registry::default_registry,
    };
    use pumpkin_data::BlockId;
    use pumpkin_util::math::position::BlockPos;
    use std::sync::Mutex;

    struct ObserveEndpoint(Arc<Mutex<Vec<i32>>>);
    impl BlockMetadata for ObserveEndpoint {
        fn ids() -> Box<[BlockId]> {
            Box::new([Block::COBWEB.id])
        }
    }
    impl BlockBehaviour for ObserveEndpoint {
        fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(args.entity.get_entity().get_frozen_ticks());
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, base_world) = vehicle_world(&directory).await?;
    let samples = Arc::new(Mutex::new(Vec::new()));
    let mut registry = default_registry();
    Arc::get_mut(&mut registry)
        .ok_or("New registry is already shared")?
        .register_override(ObserveEndpoint(samples.clone()));
    let world = Arc::new(World::load(
        base_world.level.clone(),
        base_world.level_info.clone(),
        base_world.dimension.clone(),
        registry,
        Arc::downgrade(&server),
    ));
    let chunk = ChunkData::empty_sync(0, 0);
    let pad = BlockPos::new(7, 64, 8);
    chunk.set_block_absolute_y(7, 63, 8, Block::WATER.default_state.id);
    chunk.set_block_absolute_y(7, 64, 8, Block::LILY_PAD.default_state.id);
    chunk.set_block_absolute_y(8, 64, 8, Block::POWDER_SNOW.default_state.id);
    chunk.set_block_absolute_y(10, 64, 14, Block::COBWEB.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let start = Vector3::new(4.5, 64.125, 8.5);
    let corner = Vector3::new(10.5, 64.125, 8.5);
    let destination = Vector3::new(10.5, 64.125, 14.5);
    let boat = mounted_java_boat(&world, &rider, start);
    let entity = boat.get_entity();
    assert_eq!(world.get_block(&pad), &Block::LILY_PAD);

    queue_vehicle_position(&rider, corner, 0.0)?;
    queue_vehicle_position(&rider, destination, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(entity.pos.load(), destination);
    assert_eq!(world.get_block(&pad), &Block::LILY_PAD);
    assert_eq!(entity.get_frozen_ticks(), 0);
    boat.tick(boat.as_ref(), &server);
    assert_eq!(world.get_block(&pad), &Block::AIR);
    assert_eq!(entity.get_frozen_ticks(), 1);
    assert_eq!(
        samples
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_slice(),
        [0, 1],
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_vehicle_extinguishes_after_lava_and_water_contact_in_the_same_step() -> TestResult {
    use pumpkin_protocol::{bedrock::client::CPlaySound, packet::Packet};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (watcher, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    // Keep the boat alive for both inside-block passes so the assertion tests
    // the order of effects independently of the damage threshold.
    server
        .plugin_manager
        .register_blocking::<crate::plugin::api::events::vehicle::vehicle_damage::VehicleDamageEvent, _>(
            Arc::new(PreventVehicleDamage),
            EventPriority::Normal,
            None,
        );
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    for (first, second) in [(&Block::WATER, &Block::LAVA), (&Block::LAVA, &Block::WATER)] {
        chunk.set_block_absolute_y(8, 64, 8, first.default_state.id);
        chunk.set_block_absolute_y(9, 64, 8, second.default_state.id);
        let boat = BoatEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(0.5, 0.0, 0.0),
            &EntityType::OAK_BOAT,
        ));
        boat.get_entity().set_silent(true);
        boat.get_entity().fire_ticks.store(10, Ordering::Relaxed);
        boat.get_entity().set_frozen_ticks(40);
        boat.tick(&boat, &server);
        assert!(!boat.get_entity().is_removed());
        assert!(!boat.get_entity().is_on_fire());
        assert_eq!(boat.get_entity().get_frozen_ticks(), 0);

        let mut fizz = 0;
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CPlaySound::PACKET_ID
                && payload
                    .as_ref()
                    .get_str()
                    .is_ok_and(|name| name.as_ref() == "random.fizz")
            {
                fizz += 1;
            }
        }
        assert_eq!(fizz, 1, "A silent hull still emits its extinguish sound");
    }
    let client = watcher.client.bedrock().ok_or("Bedrock watcher")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ride_command_uses_the_boat_exit_when_the_seat_is_below_the_floor() -> TestResult {
    use crate::command::CommandSender;

    struct VetoExit(AtomicBool);

    impl EventRwHandler<VehicleExitEvent> for VetoExit {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut VehicleExitEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for z in 8..=10 {
        chunk.set_block_absolute_y(8, 63, z, Block::STONE.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let boat = mounted_java_boat(&world, &rider, CENTER);
    let player = rider.get_entity();
    crate::entity::position_rider(boat.as_ref(), rider.as_ref());
    let seated_position = player.pos.load();
    assert!(seated_position.y < CENTER.y);
    let listener = Arc::new(VetoExit(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<VehicleExitEvent, _>(listener.clone(), EventPriority::Normal, None);
    let source = CommandSender::Console.into_source(&server).with_silent();
    let dismount = || {
        server
            .command_dispatcher
            .load()
            .execute_input("ride Notch dismount", &source)
    };
    assert_eq!(dismount().map_err(|error| error.message.get_text())?, 0);
    assert_mounted(boat.get_entity(), player);
    assert_eq!(player.pos.load(), seated_position);
    listener.0.store(false, Ordering::Relaxed);
    let result = dismount().map_err(|error| error.message.get_text())?;

    assert_eq!(result, 1);
    assert!(!player.has_vehicle());
    assert!(!boat.get_entity().has_passenger(rider.entity_id()));
    assert_eq!(player.pos.load().y, CENTER.y);
    assert_eq!(player.pos.load().x, CENTER.x);
    assert!(player.pos.load().z > CENTER.z);
    assert!(
        rider
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|(_, position)| position == player.pos.load())
    );
    world.level.shutdown().await;
    Ok(())
}

struct ObserveBoatMount {
    boat: Arc<BoatEntity>,
    passenger: Arc<dyn EntityBase>,
    detaches: bool,
    entry_position: Vector3<f64>,
    mount_event_seen: AtomicBool,
    mount_packet_seen: AtomicBool,
}

impl EventRwHandler<GenericGameEvent> for ObserveBoatMount {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.event_key == GameEvent::EntityMount.name() {
                let hull = self.boat.get_entity();
                let passenger = self.passenger.get_entity();
                assert_eq!(event.position, hull.pos.load());
                assert_mounted(hull, passenger);
                assert_eq!(passenger.pos.load(), self.entry_position);
                assert_eq!(passenger.pose.load(), EntityPose::Standing);
                assert!(!passenger.is_leashed());
                assert!(!self.mount_event_seen.swap(true, Ordering::Relaxed));
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for ObserveBoatMount {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::java::client::play::{CPlayerPosition, CSetPassengers};

        Box::pin(async move {
            let mut data = event.payload.as_ref();
            let hull = self.boat.get_entity();
            let passenger = self.passenger.get_entity();
            if !self.detaches
                && event.packet_id == CPlayerPosition::to_id(CURRENT_MC_VERSION)
                && passenger.has_vehicle()
            {
                assert!(self.mount_event_seen.load(Ordering::Relaxed));
                assert_eq!(passenger.yaw.load().to_bits(), 105.0f32.to_bits());
                assert_eq!(passenger.body_yaw.load().to_bits(), 0.0f32.to_bits());
                assert_eq!(passenger.velocity.load(), Vector3::default());
            }
            if event.packet_id == CSetPassengers::to_id(CURRENT_MC_VERSION)
                && data.get_var_int().is_ok_and(|id| id.0 == hull.entity_id)
                && data.get_var_int().is_ok_and(|count| count.0 == 1)
                && data
                    .get_var_int()
                    .is_ok_and(|id| id.0 == passenger.entity_id)
            {
                assert!(self.mount_event_seen.load(Ordering::Relaxed));
                assert_mounted(hull, passenger);
                assert_eq!(passenger.pose.load(), EntityPose::Standing);
                assert!(!passenger.is_leashed());
                assert!(!self.mount_packet_seen.swap(true, Ordering::Relaxed));
                if self.detaches {
                    hull.remove_passenger_on_disconnect(passenger.entity_id);
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_pickup_finishes_mount_effects_before_passenger_packet() -> TestResult {
    assert_boat_mount_packet_order(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_interaction_emits_committed_mount_before_passenger_packet() -> TestResult {
    assert_boat_mount_packet_order(false).await
}

async fn assert_boat_mount_packet_order(pickup: bool) -> TestResult {
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_protocol::java::client::play::CKeepAlive;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (watcher, mut peer) = java_rider(&server, &world, "Notch")?;
    let client = watcher.client.java().ok_or("Missing Java watcher")?;
    client.player.store(Arc::new(Some(watcher.clone())));
    watcher.get_entity().set_pos(CENTER.add_raw(3.0, 0.0, 0.0));
    watch_vehicle_chunk(&watcher)?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let hull = boat.get_entity();
    hull.set_has_no_gravity(true);
    world.spawn_entity(boat.clone());
    let passenger: Arc<dyn EntityBase> = if pickup {
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        pig.get_entity()
            .attach_leash(&(watcher.clone() as Arc<dyn EntityBase>));
        world.spawn_entity(pig.clone());
        pig
    } else {
        watcher.clone()
    };
    let rider = passenger.get_entity();
    rider.set_pose(EntityPose::Crouching);
    rider.set_rotation(150.0, -14.0);
    if !pickup {
        rider.velocity.store(Vector3::new(0.25, 0.125, 0.0));
    }
    assert!(!rider.has_vehicle());
    assert!(!hull.has_passengers());
    assert_eq!(rider.pose.load(), EntityPose::Crouching);
    assert_eq!(rider.is_leashed(), pickup);

    let listener = Arc::new(ObserveBoatMount {
        boat: boat.clone(),
        passenger: passenger.clone(),
        detaches: pickup,
        entry_position: rider.pos.load(),
        mount_event_seen: AtomicBool::new(false),
        mount_packet_seen: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(listener.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);

    if pickup {
        boat.tick(boat.as_ref(), &server);
        java_writer_fence(client).await?;
        assert!(!rider.has_vehicle());
        assert!(!hull.has_passengers());
        assert!(!rider.is_leashed());
    } else {
        assert!(boat.interact(&watcher, &mut ItemStack::EMPTY.clone()));
        java_writer_fence(client).await?;
        assert_mounted(hull, rider);
    }
    assert!(listener.mount_event_seen.load(Ordering::Relaxed));
    assert!(listener.mount_packet_seen.load(Ordering::Relaxed));
    assert_eq!(rider.pose.load(), EntityPose::Standing);
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let (published, placement) = read_vehicle_passenger_updates(&mut peer, hull.entity_id).await?;
    // The writer processes the committed mount before a listener's nested detach.
    if pickup {
        assert_eq!(published, [vec![rider.entity_id], vec![]]);
    } else {
        assert_eq!(published, [vec![rider.entity_id]]);
    }
    assert_eq!(placement.is_some(), !pickup);
    if let Some(placement) = placement {
        assert_java_seat_and_exit_confirmation(hull, &watcher, &placement, listener.entry_position)
            .await?;
    }
    client.player.store(Arc::new(None));
    client.close();
    world.level.shutdown().await;
    Ok(())
}

async fn assert_java_seat_and_exit_confirmation(
    hull: &Entity,
    watcher: &crate::entity::player::Player,
    placement: &pumpkin_protocol::java::client::play::CPlayerPosition,
    entry_position: Vector3<f64>,
) -> TestResult {
    use pumpkin_protocol::{PositionFlag, java::server::play::SConfirmTeleport};

    let rider = watcher.get_entity();
    let client = watcher.client.java().ok_or("Missing Java watcher")?;
    assert_ne!(placement.position, entry_position);
    assert_eq!(placement.position, rider.pos.load());
    assert_eq!(placement.yaw.to_bits(), 0.0f32.to_bits());
    assert_eq!(placement.pitch.to_bits(), 0.0f32.to_bits());
    assert_eq!(
        placement.relatives,
        [PositionFlag::YRot, PositionFlag::XRot]
    );
    assert_eq!(rider.yaw.load().to_bits(), 105.0f32.to_bits());
    assert_eq!(rider.pitch.load().to_bits(), (-14.0f32).to_bits());

    let pending = || {
        *watcher
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    let confirm = |teleport_id, position, yaw| {
        client.handle_confirm_teleport(
            watcher,
            &SConfirmTeleport {
                teleport_id,
                position,
                yaw,
                pitch: -14.0,
            },
        );
    };
    confirm(placement.teleport_id, placement.position, 150.0);
    assert_eq!(pending(), None);
    assert_eq!(rider.yaw.load().to_bits(), 150.0f32.to_bits());
    let carrier = rider.get_vehicle().ok_or("Missing boat attachment")?;
    crate::entity::position_rider(carrier.as_ref(), watcher);
    assert_eq!(rider.yaw.load().to_bits(), 105.0f32.to_bits());

    hull.remove_passenger(rider.entity_id);
    // The writer accepts the exit destination and arms look confirmation.
    java_writer_fence(client).await?;
    let (exit_id, exit) = pending().ok_or("Missing exit confirmation")?;
    assert_ne!(exit_id, placement.teleport_id);
    confirm(placement.teleport_id, placement.position, -150.0);
    assert_eq!(pending(), Some((exit_id, exit)));
    assert_eq!(rider.pos.load(), exit);
    assert_eq!(rider.yaw.load().to_bits(), 105.0f32.to_bits());
    confirm(exit_id, exit.add_raw(0.5, 0.0, 0.0), 150.0);
    assert_eq!(pending(), None);
    assert_eq!(rider.pos.load(), exit);
    assert_eq!(rider.yaw.load().to_bits(), 150.0f32.to_bits());
    assert!(!client.is_closed());
    Ok(())
}

pub(super) async fn read_vehicle_passenger_updates(
    peer: &mut tokio::io::DuplexStream,
    vehicle_id: i32,
) -> Result<
    (
        Vec<Vec<i32>>,
        Option<pumpkin_protocol::java::client::play::CPlayerPosition>,
    ),
    Box<dyn std::error::Error>,
> {
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CKeepAlive, CPlayerPosition, CSetPassengers},
            packet_decoder::TCPNetworkDecoder,
        },
    };

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut lists = Vec::new();
        let mut placement = None;
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                let marker = payload.get_i64_be()?;
                if marker == i64::MIN {
                    continue;
                }
                assert_eq!(marker, 73);
                return Ok((lists, placement));
            }
            if packet.id == CPlayerPosition::to_id(CURRENT_MC_VERSION) {
                assert!(lists.is_empty());
                assert!(placement.is_none());
                placement = Some(CPlayerPosition::read(&mut payload, &CURRENT_MC_VERSION)?);
            }
            if packet.id == CSetPassengers::to_id(CURRENT_MC_VERSION)
                && payload.get_var_int()?.0 == vehicle_id
            {
                let count = payload.get_var_int()?.0;
                let passengers = (0..count)
                    .map(|_| payload.get_var_int().map(|id| id.0))
                    .collect::<Result<Vec<_>, _>>()?;
                lists.push(passengers);
            }
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_boarding_an_occupied_boat_takes_the_controls() -> TestResult {
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_protocol::java::{client::play::CKeepAlive, server::play::SConfirmTeleport};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let (viewer, mut bedrock_packets) = bedrock_rider(&server, &world, "jeb_").await?;
    mark_origin_chunk_sent(&viewer);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::BAMBOO_RAFT,
    )));
    world.spawn_entity(boat.clone());
    let hull = boat.get_entity();
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(pig.clone());
    let pig_id = pig.get_entity().entity_id;
    hull.add_passenger(boat.clone(), pig);
    assert_eq!(
        bedrock_links(&mut bedrock_packets, hull.entity_id)?,
        [(i64::from(pig_id), 1)]
    );

    let (driver, mut peer) = java_rider(&server, &world, "Notch")?;
    driver.get_entity().set_pos(CENTER);
    world
        .entity_tracker
        .add_entity(&(driver.clone() as Arc<dyn EntityBase>), &world);
    for id in [hull.entity_id, pig_id] {
        world
            .entity_tracker
            .get_tracked_entity(id)
            .ok_or("Missing boat or passenger tracker")?
            .add_pairing(&driver);
    }
    let client = driver.client.java().ok_or("Missing Java client")?;
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let (initial, _) = read_vehicle_passenger_updates(&mut peer, hull.entity_id).await?;
    assert_eq!(initial, [vec![pig_id]]);
    assert!(boat.interact(&driver, &mut ItemStack::EMPTY.clone()));
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let (passengers, seat) = read_vehicle_passenger_updates(&mut peer, hull.entity_id).await?;
    assert_eq!(passengers, [vec![driver.entity_id(), pig_id]]);
    assert_eq!(
        bedrock_links(&mut bedrock_packets, hull.entity_id)?,
        [(i64::from(driver.entity_id()), 1), (i64::from(pig_id), 2)],
    );
    let seat = seat.ok_or("Mount did not send a seat correction")?;
    client.handle_confirm_teleport(
        &driver,
        &SConfirmTeleport {
            teleport_id: seat.teleport_id,
            position: seat.position,
            yaw: 0.0,
            pitch: 0.0,
        },
    );
    let destination = CENTER.add_raw(0.1, 0.0, 0.0);
    queue_vehicle_position(&driver, destination, 0.0)?;
    world
        .process_player_packets(&world.server.upgrade().ok_or("missing server")?)
        .await?;
    assert_eq!(hull.pos.load(), destination);

    hull.remove_passenger(pig_id);
    let (second_player, _peer) = java_rider(&server, &world, "deadmau5")?;
    second_player.get_entity().set_pos(destination);
    world
        .entity_tracker
        .add_entity(&(second_player.clone() as Arc<dyn EntityBase>), &world);
    assert!(boat.interact(&second_player, &mut ItemStack::EMPTY.clone()));
    assert_eq!(
        bedrock_links(&mut bedrock_packets, hull.entity_id)?,
        [
            (i64::from(pig_id), 0),
            (i64::from(second_player.entity_id()), 2),
        ],
    );
    assert_eq!(
        boat.get_controlling_passenger()
            .map(|rider| rider.get_entity().entity_id),
        Some(driver.entity_id())
    );
    let client = viewer.client.bedrock().ok_or("Missing Bedrock viewer")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_seating_sets_animal_facing_and_preserves_the_breeze_turn_exception() -> TestResult {
    use crate::entity::{mob::breeze::BreezeEntity, position_rider};

    let directory = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&directory).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let breeze = BreezeEntity::new(Entity::new(world.clone(), CENTER, &EntityType::BREEZE));
    for passenger in [pig.get_entity(), breeze.get_entity()] {
        passenger.set_rotation(140.0, 0.0);
    }
    let carrier = boat.get_entity();
    carrier.add_passenger_silently(boat.clone(), pig.clone());
    position_rider(boat.as_ref(), pig.as_ref());
    let pig_entity = pig.get_entity();
    assert_eq!(pig_entity.yaw.load().to_bits(), 0.0f32.to_bits());
    assert_eq!(pig_entity.head_yaw.load().to_bits(), 75.0f32.to_bits());

    carrier.add_passenger_silently(boat.clone(), breeze.clone());
    position_rider(boat.as_ref(), pig.as_ref());
    position_rider(boat.as_ref(), breeze.as_ref());
    let expected_yaw: f32 = if pig_entity.entity_id % 2 == 0 {
        90.0
    } else {
        270.0
    };
    assert_eq!(pig_entity.yaw.load().to_bits(), expected_yaw.to_bits());
    assert_eq!(pig_entity.body_yaw.load().to_bits(), expected_yaw.to_bits());
    assert_eq!(breeze.get_entity().yaw.load().to_bits(), 140.0f32.to_bits());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_baby_hoglin_uses_the_animal_seat_in_a_full_boat() -> TestResult {
    use crate::entity::{ageable::AgeableMob, mob::hoglin::HoglinEntity, position_rider};

    let directory = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&directory).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let hoglin = HoglinEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HOGLIN));
    hoglin.set_baby(true);
    let rider = hoglin.get_entity();
    rider.set_rotation(140.0, 0.0);
    let hull = boat.get_entity();
    hull.add_passenger_silently(boat.clone(), hoglin.clone());
    position_rider(boat.as_ref(), hoglin.as_ref());
    assert_eq!(rider.yaw.load().to_bits(), 0.0f32.to_bits());

    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    hull.add_passenger_silently(boat.clone(), pig);
    position_rider(boat.as_ref(), hoglin.as_ref());
    let expected_yaw = if rider.entity_id % 2 == 0 {
        90.0f32
    } else {
        270.0
    };
    assert_eq!(rider.yaw.load().to_bits(), expected_yaw.to_bits());
    assert_eq!(rider.body_yaw.load().to_bits(), expected_yaw.to_bits());
    let seat = boat
        .passenger_attachment_point(hoglin.as_ref(), 0)
        .ok_or("Missing hoglin seat")?;
    assert_eq!(seat.z.to_bits(), f64::from(0.4f32).to_bits());
    world.level.shutdown().await;
    Ok(())
}

fn read_saved_attachment(player: &crate::entity::player::Player, vehicle: &Entity) {
    use pumpkin_nbt::compound::NbtCompound;

    let mut attachment = NbtCompound::new();
    attachment.put_uuid("Attach", vehicle.entity_uuid);
    let mut saved = NbtCompound::new();
    saved.put_compound("RootVehicle", attachment);
    player.read_custom_nbt(&saved);
}

fn load_saved_vehicle(
    world: &Arc<World>,
    vehicle: &Entity,
) -> TestResult<Vec<Arc<dyn EntityBase>>> {
    let mut record = pumpkin_nbt::compound::NbtCompound::new();
    vehicle.write_nbt(&mut record);
    let pos = vehicle.chunk_pos.load();
    world.level.spawn_entity_generation(pos);
    let chunk = world
        .level
        .get_entity_chunk_sync(&pos)
        .ok_or("missing vehicle chunk")?;
    *chunk.data.lock().unwrap_or_else(PoisonError::into_inner) = vec![record];
    world
        .activate_entity_chunk(&chunk)
        .ok_or_else(|| "Expected first load".into())
}

fn with_busy_passengers(carrier: &Entity, pair: impl FnOnce()) -> TestResult {
    // Bound the old blocking path so a regression fails instead of hanging.
    std::thread::scope(|scope| -> TestResult {
        let (ready, locked) = std::sync::mpsc::channel();
        let (release, done) = std::sync::mpsc::channel();
        let holder = scope.spawn(move || {
            let _guard = carrier
                .passengers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let _ = ready.send(());
            done.recv_timeout(std::time::Duration::from_secs(5))
        });
        locked.recv()?;
        pair();
        let _ = release.send(());
        holder
            .join()
            .map_err(|_| "passenger lock holder panicked")?
            .map_err(|_| "pairing blocked on a busy saved mount")?;
        Ok(())
    })
}

struct MountObserver(AtomicBool, Vector3<f64>);

impl EventRwHandler<GenericGameEvent> for MountObserver {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.event_key == GameEvent::EntityMount.name() && event.position == self.1 {
                self.0.store(true, Ordering::Relaxed);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_vehicle_reattachment_sends_seat_without_mount_effects() -> TestResult {
    use pumpkin_data::advancement::Advancement;
    use pumpkin_protocol::java::client::play::CKeepAlive;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let observer = Arc::new(MountObserver(AtomicBool::new(false), CENTER));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observer.clone(), EventPriority::Normal, None);
    let cases = [
        ("jeb_", &EntityType::MINECART),
        ("Notch", &EntityType::OAK_BOAT),
    ];
    let advancement = Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;

    for (name, vehicle_type) in cases {
        let (player, mut peer) = java_rider(&server, &world, name)?;
        let client = player.client.java().ok_or("Missing Java rider")?;
        let vehicle = Entity::new(world.clone(), CENTER, vehicle_type);
        let uuid = vehicle.entity_uuid;
        read_saved_attachment(&player, &vehicle);
        let rider = player.get_entity();
        let entry = CENTER.add_raw(2.0, 0.0, 0.0);
        rider.set_pos(entry);
        rider.set_pose(EntityPose::Crouching);
        assert!(!rider.has_vehicle());
        listen_for_saved_riding_criterion(&player, advancement);
        let loaded = load_saved_vehicle(&world, &vehicle)?;
        let [vehicle] = loaded.as_slice() else {
            return Err("Missing saved vehicle".into());
        };
        let carrier = vehicle.get_entity();
        assert_eq!(carrier.entity_uuid, uuid);
        assert!(!carrier.has_passenger(rider.entity_id));
        let pair = || {
            world
                .entity_tracker
                .update_player_chunks(&player, &world, &[carrier.chunk_pos.load()]);
        };
        if vehicle_type == &EntityType::MINECART {
            // Chunk delivery can race ahead of the first-load fallback.
            watch_vehicle_chunk(&player)?;
            with_busy_passengers(carrier, || {
                pair();
                world.restore_untracked_vehicles(&player, &loaded);
            })?;
            assert!(!rider.has_vehicle());
            world.entity_tracker.update_all(&world);
        } else {
            // A nearby carrier can also load before its chunk reaches the rider.
            world.restore_untracked_vehicles(&player, &loaded);
            assert!(!rider.has_vehicle());
            watch_vehicle_chunk(&player)?;
            pair();
        }

        assert_mounted(carrier, rider);
        assert_eq!(rider.pose.load(), EntityPose::Standing);
        assert!(
            !observer.0.load(Ordering::Relaxed),
            "save restoration emitted ENTITY_MOUNT"
        );
        assert!(
            !has_riding_progress(&player, advancement),
            "save restoration triggered a riding criterion"
        );
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (passengers, placement) =
            read_vehicle_passenger_updates(&mut peer, carrier.entity_id).await?;
        assert_eq!(passengers, [vec![rider.entity_id]]);
        let placement = placement.ok_or("Saved mount did not send a seat correction")?;
        assert_eq!(placement.position, rider.pos.load());
        assert_ne!(placement.position, entry);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_during_restore_preserves_the_saved_vehicle() -> TestResult {
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;
    use pumpkin_nbt::compound::NbtCompound;
    use std::time::Duration;
    use tokio::{sync::Notify, time::timeout};

    #[derive(Default)]
    struct PauseRestore {
        entered: Notify,
        resume: Notify,
    }

    impl EventRwHandler<EntityMountEvent> for PauseRestore {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.entered.notify_one();
                assert!(
                    timeout(Duration::from_secs(10), self.resume.notified())
                        .await
                        .is_ok()
                );
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    player.get_entity().set_pos(CENTER);
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    read_saved_attachment(&player, boat.get_entity());
    let pause = Arc::new(PauseRestore::default());
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(pause.clone(), EventPriority::Normal, None);
    let saved_attachment = || {
        let mut saved = NbtCompound::new();
        player.write_custom_nbt(&mut saved);
        saved
            .get_compound("RootVehicle")
            .and_then(|root| root.get_uuid("Attach"))
    };
    let restore = tokio::task::spawn_blocking({
        let player = player.clone();
        let boat = boat.clone();
        move || player.try_restore_vehicle(&boat)
    });
    timeout(Duration::from_secs(5), pause.entered.notified()).await?;
    player.remove().await;
    let during = saved_attachment();
    pause.resume.notify_one();
    restore.await?;

    let expected = Some(boat.get_entity().entity_uuid);
    assert_eq!((during, saved_attachment()), (expected, expected));
    assert!(!player.get_entity().has_vehicle());
    assert!(!boat.get_entity().has_passengers());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_restore_during_disconnect_preserves_the_saved_vehicle() -> TestResult {
    use pumpkin_nbt::compound::NbtCompound;

    struct RestoreOnDetach {
        entity: Entity,
        attempted: AtomicBool,
    }

    impl EntityBase for RestoreOnDetach {
        fn get_entity(&self) -> &Entity {
            &self.entity
        }

        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }

        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }

        fn on_passenger_removed(&self, passenger: &dyn EntityBase, _: bool) {
            // Complete a late pairing after detach but before world removal.
            let world = self.entity.world.load_full();
            if let Some(player) = world.get_player_by_id(passenger.get_entity().entity_id)
                && let Some(tracked) = world
                    .entity_tracker
                    .get_tracked_entity(self.entity.entity_id)
            {
                assert!(!player.get_entity().has_vehicle());
                assert!(!self.entity.has_passengers());
                player.try_restore_vehicle(&tracked.entity);
                self.attempted.store(true, Ordering::Relaxed);
            }
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    player.get_entity().set_pos(CENTER);
    let carrier = Arc::new(RestoreOnDetach {
        entity: Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT),
        attempted: AtomicBool::new(false),
    });
    assert!(world.spawn_entity(carrier.clone()));
    assert!(
        carrier
            .entity
            .add_passenger(carrier.clone(), player.clone())
    );

    player.remove().await;
    assert!(carrier.attempted.load(Ordering::Relaxed));
    assert!(!player.get_entity().has_vehicle());
    assert!(!carrier.entity.has_passengers());
    let mut saved = NbtCompound::new();
    player.write_custom_nbt(&mut saved);
    assert_eq!(
        saved
            .get_compound("RootVehicle")
            .and_then(|root| root.get_uuid("Attach")),
        Some(carrier.entity.entity_uuid)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_leave_listener_cannot_force_a_new_ride_over_the_saved_vehicle() -> TestResult {
    use crate::plugin::api::events::player::player_leave::PlayerLeaveEvent;
    use pumpkin_nbt::compound::NbtCompound;
    use std::sync::OnceLock;

    struct RemountOnLeave {
        destination: Arc<BoatEntity>,
        accepted: OnceLock<bool>,
    }

    impl EventRwHandler<PlayerLeaveEvent> for RemountOnLeave {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerLeaveEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(!event.player.get_entity().has_vehicle());
                let accepted = self
                    .destination
                    .get_entity()
                    .add_passenger_forced(self.destination.clone(), event.player.clone());
                assert!(self.accepted.set(accepted).is_ok());
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    player.get_entity().set_pos(CENTER);
    let spawn_boat = |position| {
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            position,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        boat
    };
    let original = spawn_boat(CENTER);
    let listener = Arc::new(RemountOnLeave {
        destination: spawn_boat(CENTER.add_raw(3.0, 0.0, 0.0)),
        accepted: OnceLock::new(),
    });
    let hull = original.get_entity();
    assert!(hull.add_passenger(original.clone(), player.clone()));
    server
        .plugin_manager
        .register_blocking::<PlayerLeaveEvent, _>(listener.clone(), EventPriority::Normal, None);

    player.remove().await;
    let mut saved = NbtCompound::new();
    player.write_custom_nbt(&mut saved);
    let attachment = saved
        .get_compound("RootVehicle")
        .and_then(|root| root.get_uuid("Attach"));
    assert_eq!(
        (listener.accepted.get().copied(), attachment),
        (Some(false), Some(hull.entity_uuid))
    );
    assert!(!player.get_entity().has_vehicle());
    assert!(!hull.has_passenger(player.entity_id()));
    assert!(
        !listener
            .destination
            .get_entity()
            .has_passenger(player.entity_id())
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_world_transfer_with_the_cart_restores_the_rider_in_the_destination() -> TestResult {
    transfer_with_cart(false, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_world_transfer_with_the_cart_restores_the_rider_in_the_destination() -> TestResult
{
    transfer_with_cart(true, false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn world_transfer_with_the_cart_yields_to_a_newer_teleport() -> TestResult {
    transfer_with_cart(false, true).await
}

fn observe_cart_arrival(server: &Server) -> Arc<tokio::sync::Notify> {
    use crate::plugin::api::events::player::player_changed_world::PlayerChangedWorldEvent;

    struct Arrival(Arc<tokio::sync::Notify>);
    impl EventRwHandler<PlayerChangedWorldEvent> for Arrival {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerChangedWorldEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move { self.0.notify_one() })
        }
    }
    let arrival = Arc::new(tokio::sync::Notify::new());
    server
        .plugin_manager
        .register_blocking::<PlayerChangedWorldEvent, _>(
            Arc::new(Arrival(arrival.clone())),
            EventPriority::Normal,
            None,
        );
    arrival
}

async fn wait_for_cart_arrival(
    arrival: &tokio::sync::Notify,
    java_peer: Option<&mut tokio::io::DuplexStream>,
    player: &crate::entity::player::Player,
) -> TestResult {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        if let Some(peer) = java_peer {
            let mut sink = tokio::io::sink();
            tokio::select! {
                () = arrival.notified() => {}
                result = tokio::io::copy(peer, &mut sink) => panic!("Java transport closed during transfer: {result:?}"),
            }
        } else {
            arrival.notified().await;
        }
    })
    .await?;
    if let Some(client) = player.client.java() {
        client.clear_player();
        assert_eq!(
            player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sent_chunks_count(),
            1
        );
    }
    Ok(())
}

async fn transfer_with_cart(bedrock: bool, superseded: bool) -> TestResult {
    use pumpkin_data::dimension::Dimension;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    // A transfer test should never wait for terrain generation. Bind the
    // Java client so the real center-chunk delivery runs before remounting.
    activate_origin_chunk(&nether);
    let mut java_peer = None;
    let mut bedrock_peer = None;
    let player = if bedrock {
        let (rider, peer) = bedrock_rider(&server, &world, "Rider").await?;
        bedrock_peer = Some(peer);
        rider
    } else {
        let (rider, peer) = java_rider(&server, &world, "Rider")?;
        rider
            .client
            .java()
            .ok_or("Missing Java client")?
            .set_player(rider.clone());
        java_peer = Some(peer);
        rider
    };
    let original = Entity::new(world.clone(), CENTER, &EntityType::MINECART);
    let loaded = load_saved_vehicle(&world, &original)?;
    let [cart] = loaded.as_slice() else {
        return Err("Missing source minecart".into());
    };
    let carrier = cart.get_entity();
    assert!(carrier.add_passenger_forced(cart.clone(), player.clone()));
    let destination = Vector3::new(0.5, 100.0, 0.5);
    let observer = Arc::new(MountObserver(AtomicBool::new(false), destination));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observer.clone(), EventPriority::Normal, None);
    let advancement = pumpkin_data::advancement::Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;
    listen_for_saved_riding_criterion(&player, advancement);
    let arrival = observe_cart_arrival(&server);
    let Some(Teleported::ToWorld(transferred)) =
        carrier.teleport_and_return(destination, None, None, &nether, TeleportCause::Unknown)
    else {
        return Err("Missing destination cart".into());
    };
    wait_for_cart_arrival(&arrival, java_peer.as_mut(), &player).await?;
    assert_eq!(nether.pending_mounts.len(), 1, "arrival lost its mount");
    let replacement = destination.add_raw(8.0, 0.0, 0.0);
    if superseded {
        player.request_teleport(replacement, 0.0, 0.0);
    }
    if bedrock {
        let tracker = nether
            .entity_tracker
            .get_tracked_entity(transferred.get_entity().entity_id)
            .ok_or("Missing destination tracker")?;
        tracker.add_pairing(&player);
    }
    nether.maintain_regions().await?;
    nether.drain_pending_portal_teleports().await?;
    if let Some(mut packets) = bedrock_peer {
        assert_eq!(
            super::vehicle_tests::bedrock_links(&mut packets, transferred.get_entity().entity_id)?,
            [(i64::from(player.entity_id()), 1)]
        );
    }
    assert!(Arc::ptr_eq(&player.world(), &nether));
    assert!(!carrier.has_passenger(player.entity_id()));
    if superseded {
        assert!(!player.get_entity().has_vehicle());
        assert!(!transferred.get_entity().has_passenger(player.entity_id()));
        assert_eq!(player.get_entity().pos.load(), replacement);
    } else {
        assert_mounted(transferred.get_entity(), player.get_entity());
    }
    assert!(
        !observer.0.load(Ordering::Relaxed),
        "transfer emitted ENTITY_MOUNT"
    );
    assert!(!has_riding_progress(&player, advancement));
    if superseded {
        // A fresh mount on this same cart must reach both observers.
        assert!(
            transferred
                .get_entity()
                .add_passenger_forced(transferred.clone(), player.clone())
        );
        assert!(observer.0.load(Ordering::Relaxed));
        assert!(has_riding_progress(&player, advancement));
    }
    if let Some(client) = player.client.bedrock() {
        client.clear_player();
        client.close().await;
    }
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_world_transfer_detaches_the_restored_minecart() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_nbt::compound::NbtCompound;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    activate_origin_chunk(&nether);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let rider = player.get_entity();
    let original = Entity::new(world.clone(), CENTER, &EntityType::MINECART);
    read_saved_attachment(&player, &original);
    rider.set_pos(CENTER);
    let loaded = load_saved_vehicle(&world, &original)?;
    let [cart] = loaded.as_slice() else {
        return Err("Missing saved minecart".into());
    };
    let carrier = cart.get_entity();
    world
        .entity_tracker
        .get_tracked_entity(carrier.entity_id)
        .ok_or("Missing minecart tracker")?
        .add_pairing(&player);
    assert_mounted(carrier, rider);

    let destination = Vector3::new(0.5, 100.0, 0.5);
    player
        .teleport_world(nether.clone(), destination, None, None)
        .await;
    assert!(Arc::ptr_eq(&player.world(), &nether));
    assert_eq!(rider.pos.load(), destination);
    crate::entity::position_rider(cart.as_ref(), player.as_ref());
    let mut saved = NbtCompound::new();
    player.write_custom_nbt(&mut saved);
    assert!(!rider.has_vehicle());
    assert!(!carrier.has_passenger(rider.entity_id));
    assert!(saved.get("RootVehicle").is_none());
    assert_eq!(rider.pos.load(), destination);
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn teleport_before_pairing_discards_the_saved_vehicle() -> TestResult {
    use pumpkin_nbt::compound::NbtCompound;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let rider = player.get_entity();
    let original = Entity::new(world.clone(), CENTER, &EntityType::MINECART);
    read_saved_attachment(&player, &original);
    player.send_initial_teleport(
        CENTER,
        0.0,
        0.0,
        player.get_entity().teleport_revision(),
        player.chunk_send_epoch.load(Ordering::Acquire),
    );
    let loaded = load_saved_vehicle(&world, &original)?;
    let [vehicle] = loaded.as_slice() else {
        return Err("Missing saved vehicle".into());
    };
    let tracker = world
        .entity_tracker
        .get_tracked_entity(vehicle.get_entity().entity_id)
        .ok_or("Missing saved vehicle tracker")?;
    assert!(!tracker.is_seen_by(&player.gameprofile.id));
    let saved_attachment = || {
        let mut saved = NbtCompound::new();
        player.write_custom_nbt(&mut saved);
        saved
            .get_compound("RootVehicle")
            .and_then(|root| root.get_uuid("Attach"))
    };
    assert_eq!(saved_attachment(), Some(original.entity_uuid));

    let destination = CENTER.add_raw(12.0, 0.0, 0.0);
    player.request_teleport(destination, 0.0, 0.0);
    assert_eq!(rider.pos.load(), destination);
    let before_pairing = saved_attachment();
    tracker.add_pairing(&player);
    assert!(tracker.is_seen_by(&player.gameprofile.id));
    assert_eq!(
        (before_pairing, saved_attachment(), rider.has_vehicle()),
        (None, None, false)
    );
    assert!(!vehicle.get_entity().has_passenger(rider.entity_id));
    assert_eq!(rider.pos.load(), destination);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_vehicle_reattachment_is_superseded_only_by_a_committed_ride() -> TestResult {
    use super::vehicle_tests::mount_pig;
    use pumpkin_nbt::compound::NbtCompound;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let rider = player.get_entity();
    let original = Entity::new(world.clone(), CENTER, &EntityType::MINECART);
    read_saved_attachment(&player, &original);
    rider.set_pos(CENTER);
    let loaded = load_saved_vehicle(&world, &original)?;
    world.restore_untracked_vehicles(&player, &loaded);
    let [delayed] = loaded.as_slice() else {
        return Err("Missing saved vehicle".into());
    };
    let tracker = world
        .entity_tracker
        .get_tracked_entity(delayed.get_entity().entity_id)
        .ok_or("Missing saved vehicle tracker")?;
    assert!(!tracker.is_seen_by(&player.gameprofile.id));

    let saved_attachment = || {
        let mut saved = NbtCompound::new();
        player.write_custom_nbt(&mut saved);
        saved
            .get_compound("RootVehicle")
            .and_then(|root| root.get_uuid("Attach"))
    };
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let hull = boat.get_entity();
    world
        .entity_tracker
        .get_tracked_entity(hull.entity_id)
        .ok_or("Missing boat tracker")?
        .add_pairing(&player);
    let occupant = mount_pig(&world, &boat);
    assert!(!hull.add_passenger(boat.clone(), player.clone()));
    assert_eq!(saved_attachment(), Some(original.entity_uuid));

    hull.remove_passenger(occupant.get_entity().entity_id);
    assert!(hull.add_passenger(boat.clone(), player.clone()));
    assert_eq!(saved_attachment(), Some(hull.entity_uuid));
    hull.remove_passenger(rider.entity_id);
    assert!(!rider.has_vehicle());
    let mut detached = NbtCompound::new();
    player.write_custom_nbt(&mut detached);
    tracker.add_pairing(&player);
    assert!(tracker.is_seen_by(&player.gameprofile.id));
    assert_eq!(
        (detached.get("RootVehicle").is_some(), rider.has_vehicle()),
        (false, false)
    );
    assert!(!delayed.get_entity().has_passenger(rider.entity_id));
    world.level.shutdown().await;
    Ok(())
}

fn has_riding_progress(
    player: &crate::entity::player::Player,
    advancement: &'static pumpkin_data::advancement::Advancement,
) -> bool {
    player
        .advancements
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .progress
        .map
        .contains_key(advancement)
}

fn listen_for_saved_riding_criterion(
    player: &Arc<crate::entity::player::Player>,
    advancement: &'static pumpkin_data::advancement::Advancement,
) {
    use crate::entity::player::advancement::{
        ActiveCriterionListener, predicate::CriterionConditions,
    };

    let mut advancements = player
        .advancements
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    advancements.set_player(player);
    assert!(!advancements.progress.map.contains_key(advancement));
    advancements.active_listeners.insert(
        "minecraft:started_riding",
        vec![ActiveCriterionListener {
            advancement,
            criterion: advancement.criteria[0],
            conditions: Arc::new(CriterionConditions::StartedRiding(None)),
        }],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_receives_committed_pose_after_mount_callback_dismounts() -> TestResult {
    assert_bedrock_pose_after_mount_callback(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_keeps_newer_pose_from_packet_observer() -> TestResult {
    assert_bedrock_pose_after_mount_callback(true).await
}

struct ReplaceStandingPose {
    rider: Arc<crate::entity::player::Player>,
    fired: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for ReplaceStandingPose {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{
            bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
            codec::var_ulong::VarULong,
            packet::Packet,
        };

        Box::pin(async move {
            if event.packet_id == CSetActorData::PACKET_ID
                && CSetActorData::updates_key(
                    &event.payload,
                    VarULong(self.rider.entity_id() as u64),
                    pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                    entity_data_key::POSE_INDEX,
                )
                .unwrap_or(false)
                && !self.fired.swap(true, Ordering::Relaxed)
            {
                assert_eq!(self.rider.get_entity().pose.load(), EntityPose::Standing);
                self.rider.get_entity().set_pose(EntityPose::Crouching);
            }
        })
    }
}

async fn assert_bedrock_pose_after_mount_callback(replace_pose: bool) -> TestResult {
    struct DismountOnMount {
        boat: Arc<BoatEntity>,
        rider_id: i32,
    }

    impl EventRwHandler<GenericGameEvent> for DismountOnMount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::EntityMount.name() {
                    self.boat.get_entity().remove_passenger(self.rider_id);
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for z in 8..=10 {
        chunk.set_block_absolute_y(8, 63, z, Block::STONE.default_state.id);
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    mark_origin_chunk_sent(&viewer);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let rider = player.get_entity();
    rider.set_pos(CENTER);
    rider.set_pose(EntityPose::Crouching);
    world
        .entity_tracker
        .add_entity(&(player.clone() as Arc<dyn EntityBase>), &world);
    assert!(
        world
            .entity_tracker
            .get_tracked_entity(rider.entity_id)
            .is_some_and(|tracked| tracked.is_seen_by(&viewer.gameprofile.id))
    );
    while packets.try_recv().is_ok() {}
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            Arc::new(DismountOnMount {
                boat: boat.clone(),
                rider_id: rider.entity_id,
            }),
            EventPriority::Normal,
            None,
        );
    let observer = Arc::new(ReplaceStandingPose {
        rider: player.clone(),
        fired: AtomicBool::new(false),
    });
    if replace_pose {
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    }

    boat.get_entity()
        .add_passenger(boat.clone(), player.clone());

    assert!(!rider.has_vehicle());
    assert!(!boat.get_entity().has_passenger(rider.entity_id));
    assert_eq!(observer.fired.load(Ordering::Relaxed), replace_pose);
    let expected = if replace_pose {
        EntityPose::Crouching
    } else {
        EntityPose::Standing
    };
    assert_eq!(rider.pose.load(), expected);
    assert_eq!(
        read_bedrock_seat_metadata(&mut packets, rider.entity_id)?.pose,
        Some(expected as i32),
        "Bedrock viewer received a superseded pose or missed the committed pose"
    );
    world.level.shutdown().await;
    Ok(())
}

#[derive(Default)]
struct BedrockSeatMetadata {
    spawned: bool,
    pairing_marker: bool,
    pose: Option<i32>,
    width: Option<f32>,
    height: Option<f32>,
    scale: Option<f32>,
    flags: Option<i64>,
    flags_two: Option<i64>,
    name: Option<String>,
    last_equipment_id: Option<i16>,
    last_equipment_uid: Option<std::num::NonZeroI32>,
    empty_equipment_updates: usize,
    armor_updates: usize,
    last_head_equipment: Option<(i16, Option<std::num::NonZeroI32>)>,
}

fn read_bedrock_seat_metadata(
    packets: &mut BedrockQueue,
    actor_id: i32,
) -> Result<BedrockSeatMetadata, Box<dyn std::error::Error>> {
    use pumpkin_protocol::bedrock::client::mob_armor_equipment::CMobArmorEquipment;
    use pumpkin_protocol::{
        bedrock::{
            client::{
                CAddActor, CMobEquipment, CSetActorMotion,
                set_actor_data::{CSetActorData, entity_data_key},
            },
            network_item::NetworkItemStackDescriptor,
        },
        codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
        packet::Packet,
        serial::PacketRead,
    };

    let mut metadata = BedrockSeatMetadata::default();
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) == CAddActor::PACKET_ID {
            metadata.spawned |= VarLong::read(&mut payload.as_ref())?.0 == i64::from(actor_id);
            continue;
        }
        if i32::from(id) == CSetActorMotion::PACKET_ID {
            metadata.pairing_marker |= VarULong::read(&mut payload.as_ref())?.0 == u64::MAX;
            continue;
        }
        if ![
            CSetActorData::PACKET_ID,
            CMobEquipment::PACKET_ID,
            CMobArmorEquipment::PACKET_ID,
        ]
        .contains(&i32::from(id))
        {
            continue;
        }
        let mut data = payload.as_ref();
        if VarULong::read(&mut data)?.0 != actor_id as u64 {
            continue;
        }
        if i32::from(id) == CMobEquipment::PACKET_ID {
            let stack = NetworkItemStackDescriptor::read(&mut data)?;
            metadata.last_equipment_id = Some(stack.id);
            metadata.last_equipment_uid = stack.net_id;
            metadata.empty_equipment_updates += usize::from(stack.id == 0);
            continue;
        }
        if i32::from(id) == CMobArmorEquipment::PACKET_ID {
            metadata.armor_updates += 1;
            let head = NetworkItemStackDescriptor::read(&mut data)?;
            metadata.last_head_equipment = Some((head.id, head.net_id));
            continue;
        }
        let count = VarUInt::read(&mut data)?.0;
        for _ in 0..count {
            let key = VarUInt::read(&mut data)?.0;
            let kind = VarUInt::read(&mut data)?.0;
            assert_eq!(u32::from(u8::read(&mut data)?), kind);
            match (key, kind) {
                (entity_data_key::POSE_INDEX, 2) => {
                    metadata.pose = Some(VarInt::read(&mut data)?.0);
                }
                (entity_data_key::WIDTH, 3) => metadata.width = Some(f32::read(&mut data)?),
                (entity_data_key::HEIGHT, 3) => metadata.height = Some(f32::read(&mut data)?),
                (entity_data_key::SCALE, 3) => metadata.scale = Some(f32::read(&mut data)?),
                (entity_data_key::NAME, 4) => metadata.name = Some(String::read(&mut data)?),
                (entity_data_key::FLAGS, 7) => metadata.flags = Some(VarLong::read(&mut data)?.0),
                (entity_data_key::FLAGS_TWO, 7) => {
                    metadata.flags_two = Some(VarLong::read(&mut data)?.0);
                }
                (entity_data_key::SEAT_OFFSET, 8) => {
                    Vector3::<f32>::read(&mut data)?;
                }
                (_, 0) => {
                    u8::read(&mut data)?;
                }
                (_, 2) => {
                    VarInt::read(&mut data)?;
                }
                (_, 3) => {
                    f32::read(&mut data)?;
                }
                (_, 7) => {
                    VarLong::read(&mut data)?;
                }
                _ => {
                    return Err(
                        format!("Unexpected Bedrock metadata type {kind} for key {key}").into(),
                    );
                }
            }
        }
    }
    Ok(metadata)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_keeps_newer_dimensions_when_mount_pose_observer_resizes_rider() -> TestResult
{
    assert_bedrock_metadata_after_mount_resize(MountResize::Baby).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_keeps_latest_age_when_an_age_packet_observer_resizes_rider() -> TestResult {
    assert_bedrock_metadata_after_mount_resize(MountResize::RestoreAdult).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_keeps_age_and_detachment_when_an_age_observer_dismounts_rider() -> TestResult
{
    assert_bedrock_metadata_after_mount_resize(MountResize::Dismount).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MountResize {
    Baby,
    RestoreAdult,
    Dismount,
}

struct ResizeOnPose {
    boat: Arc<BoatEntity>,
    pig: Arc<PigEntity>,
    made_baby: AtomicBool,
    resize: MountResize,
    acted_on_age: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for ResizeOnPose {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::ageable::AgeableMob;
        use pumpkin_protocol::{
            bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
            codec::var_ulong::VarULong,
            packet::Packet,
        };

        Box::pin(async move {
            if event.packet_id != CSetActorData::PACKET_ID {
                return;
            }
            let rider = self.pig.get_entity();
            let updates = |key| {
                CSetActorData::updates_key(
                    &event.payload,
                    VarULong(rider.entity_id as u64),
                    pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                    key,
                )
                .unwrap_or(false)
            };
            if updates(entity_data_key::POSE_INDEX) && !self.made_baby.swap(true, Ordering::Relaxed)
            {
                assert_eq!(rider.pose.load(), EntityPose::Standing);
                self.pig.set_baby(true);
            } else if self.resize != MountResize::Baby
                && updates(entity_data_key::SCALE)
                && !self.acted_on_age.swap(true, Ordering::Relaxed)
            {
                assert!(self.pig.is_baby());
                assert!(rider.has_vehicle());
                if self.resize == MountResize::RestoreAdult {
                    self.pig.set_baby(false);
                } else {
                    self.boat.get_entity().remove_passenger(rider.entity_id);
                    rider.clear_custom_name();
                }
            }
        })
    }
}

async fn assert_bedrock_metadata_after_mount_resize(resize: MountResize) -> TestResult {
    use crate::entity::ageable::AgeableMob;
    use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    mark_origin_chunk_sent(&viewer);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(boat.clone());
    world.spawn_entity(pig.clone());
    let rider = pig.get_entity();
    rider.set_pose(EntityPose::Crouching);
    if resize == MountResize::Dismount {
        rider.set_custom_name(pumpkin_util::text::TextComponent::text("Pip"));
    }
    let adult_width = rider.width();
    assert!(!pig.is_baby());
    assert!(
        world
            .entity_tracker
            .get_tracked_entity(rider.entity_id)
            .is_some_and(|tracked| tracked.is_seen_by(&viewer.gameprofile.id))
    );
    while packets.try_recv().is_ok() {}
    let observer = Arc::new(ResizeOnPose {
        boat: boat.clone(),
        pig: pig.clone(),
        made_baby: AtomicBool::new(false),
        resize,
        acted_on_age: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

    boat.get_entity().add_passenger(boat.clone(), pig.clone());

    assert!(observer.made_baby.load(Ordering::Relaxed));
    assert_eq!(
        observer.acted_on_age.load(Ordering::Relaxed),
        resize != MountResize::Baby
    );
    let baby = resize != MountResize::RestoreAdult;
    let mounted = resize != MountResize::Dismount;
    assert_eq!(pig.is_baby(), baby);
    assert_eq!(rider.width() < adult_width, baby);
    assert_eq!(rider.has_vehicle(), mounted);
    assert_eq!(boat.get_entity().has_passenger(rider.entity_id), mounted);
    let metadata = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
    assert_eq!(metadata.pose, Some(EntityPose::Standing as i32));
    assert_eq!(
        metadata.width.map(f32::to_bits),
        Some(rider.width().to_bits())
    );
    assert_eq!(
        metadata.height.map(f32::to_bits),
        Some(rider.height().to_bits())
    );
    let expected_scale: f32 = if baby { 0.5 } else { 1.0 };
    assert_eq!(
        metadata.scale.map(f32::to_bits),
        Some(expected_scale.to_bits())
    );
    let flags = metadata.flags.ok_or("Missing rider flags")?;
    assert_eq!(
        flags & (1i64 << entity_data_flag::RIDING) != 0,
        mounted,
        "Last RIDING flag must match the rider's attachment"
    );
    assert_eq!(flags & (1i64 << entity_data_flag::BABY) != 0, baby);
    if !mounted {
        assert!(rider.custom_name.load().is_none());
        assert_eq!(
            metadata.name.as_deref(),
            Some(""),
            "Age update must preserve the cleared name"
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_keeps_species_flags_across_mount_growth_and_dismount() -> TestResult {
    use crate::entity::ageable::AgeableMob;
    use crate::entity::mob::Mob;
    use crate::entity::passive::{tamable::TamableAnimal, wolf::WolfEntity};
    use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::{
        BABY, BLOCKING, RIDING, TAMED,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    mark_origin_chunk_sent(&viewer);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let wolf = WolfEntity::new(Entity::new(world.clone(), CENTER, &EntityType::WOLF));
    world.spawn_entity(boat.clone());
    world.spawn_entity(wolf.clone());
    let rider = wolf.get_entity();
    assert!(
        world
            .entity_tracker
            .get_tracked_entity(rider.entity_id)
            .is_some_and(|tracked| tracked.is_seen_by(&viewer.gameprofile.id))
    );
    while packets.try_recv().is_ok() {}

    wolf.set_baby(true);
    let baby_scale = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?.scale;
    assert_eq!(baby_scale.map(f32::to_bits), Some(0.55f32.to_bits()));
    wolf.tame(viewer.gameprofile.id);
    let blocking = 1i64 << (BLOCKING - 64);
    wolf.get_mob_entity()
        .living_entity
        .set_bedrock_blocking(true);
    let before = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
    let flags = before.flags.ok_or("Missing tame flags")?;
    assert_ne!(flags & (1i64 << TAMED), 0);
    assert_eq!(flags & (1i64 << RIDING), 0);
    assert_eq!(before.flags_two.map(|word| word & blocking), Some(blocking));

    boat.get_entity().add_passenger(boat.clone(), wolf.clone());
    assert_mounted(boat.get_entity(), rider);
    let mounted = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
    let flags = mounted.flags.ok_or("Missing mounted flags")?;
    assert_ne!(flags & (1i64 << RIDING), 0);
    assert_ne!(flags & (1i64 << BABY), 0);
    assert_ne!(flags & (1i64 << TAMED), 0, "Mount must preserve TAMED");
    assert_eq!(
        mounted.flags_two.map(|word| word & blocking),
        Some(blocking)
    );

    wolf.set_baby(false);
    assert!(!wolf.is_baby());
    assert_mounted(boat.get_entity(), rider);
    let grown = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
    let flags = grown.flags.ok_or("Missing grown-up flags")?;
    assert_eq!(flags & (1i64 << BABY), 0, "Growing up must clear BABY");
    assert_ne!(flags & (1i64 << TAMED), 0, "Growing up must keep TAMED");
    assert_ne!(flags & (1i64 << RIDING), 0, "Growing up must keep RIDING");
    assert_eq!(grown.flags_two.map(|word| word & blocking), Some(blocking));

    boat.get_entity().remove_passenger(rider.entity_id);
    assert!(wolf.is_tame());
    assert!(!rider.has_vehicle());
    assert!(!boat.get_entity().has_passenger(rider.entity_id));
    let detached = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
    let flags = detached.flags.ok_or("Missing detached flags")?;
    assert_eq!(flags & (1i64 << RIDING), 0);
    assert_ne!(flags & (1i64 << TAMED), 0, "Dismount must preserve TAMED");
    assert_eq!(
        detached.flags_two.map(|word| word & blocking),
        Some(blocking)
    );
    world.level.shutdown().await;
    Ok(())
}

struct ExpireAngerOnMountFlags {
    world: Arc<World>,
    rider_id: i32,
    expired: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for ExpireAngerOnMountFlags {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{
            bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
            codec::var_ulong::VarULong,
            packet::Packet,
        };
        Box::pin(async move {
            if event.packet_id == CSetActorData::PACKET_ID
                && CSetActorData::updates_key(
                    &event.payload,
                    VarULong(self.rider_id as u64),
                    pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                    entity_data_key::FLAGS,
                )
                .unwrap_or(false)
                && !self.expired.swap(true, Ordering::Relaxed)
            {
                self.world
                    .level_time
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .world_age += 1;
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_gets_current_mount_flags_when_wolf_anger_expires() -> TestResult {
    use crate::entity::{mob::neutral::NeutralMob, passive::wolf::WolfEntity};
    use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::{ANGRY, RIDING};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    viewer
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(chunk);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let wolf = WolfEntity::new(Entity::new(world.clone(), CENTER, &EntityType::WOLF));
    let rider = wolf.get_entity();
    let now = world
        .level_time
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .world_age;
    wolf.set_anger_end_time(now + 1);
    assert!(wolf.is_angry());
    world.spawn_entity(boat.clone());
    world.spawn_entity(wolf.clone());
    assert!(!rider.has_vehicle());
    assert!(
        world
            .entity_tracker
            .get_tracked_entity(rider.entity_id)
            .is_some_and(|tracked| tracked.is_seen_by(&viewer.gameprofile.id))
    );
    while packets.try_recv().is_ok() {}

    let observer = Arc::new(ExpireAngerOnMountFlags {
        world: world.clone(),
        rider_id: rider.entity_id,
        expired: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    boat.get_entity().add_passenger(boat.clone(), wolf.clone());
    assert_mounted(boat.get_entity(), rider);
    assert!(observer.expired.load(Ordering::Relaxed));
    assert!(!wolf.is_angry());
    let flags = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?
        .flags
        .ok_or("Missing mounted flags after anger expired")?;
    assert_ne!(flags & (1i64 << RIDING), 0);
    assert_eq!(flags & (1i64 << ANGRY), 0);
    world.level.shutdown().await;
    Ok(())
}

pub(super) fn java_equipment_watcher(
    server: &Arc<Server>,
    world: &Arc<World>,
) -> Result<(Arc<crate::entity::player::Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>>
{
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let (watcher, peer) = java_rider(server, world, "EquipmentViewer")?;
    let client = watcher.client.java().ok_or("Java watcher")?;
    client.player.store(Arc::new(Some(watcher.clone())));
    watcher.get_entity().set_pos(CENTER.add_raw(3.0, 0.0, 0.0));
    watcher.watched_section.store(Cylindrical::new(
        chunk,
        std::num::NonZeroU8::new(4).ok_or("distance")?,
    ));
    Ok((watcher, peer))
}

pub(super) fn mob_offhand(
    living: &crate::entity::living::LivingEntity,
) -> pumpkin_data::item_stack::ItemStack {
    living
        .entity_equipment
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&pumpkin_data::data_component_impl::EquipmentSlot::OFF_HAND)
}

pub(super) async fn read_equipment_updates(
    peer: tokio::io::DuplexStream,
    rider_id: i32,
) -> Result<(Vec<(i8, pumpkin_data::item_stack::ItemStack)>, Vec<i32>), Box<dyn std::error::Error>>
{
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CKeepAlive, CRemoveEntities, CSetEquipment, CSpawnEntity},
            packet_decoder::TCPNetworkDecoder,
        },
    };

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut updates = Vec::new();
        let mut lifecycle = Vec::new();
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                let marker = payload.get_i64_be()?;
                if marker == i64::MIN {
                    continue;
                }
                assert_eq!(marker, 73);
                return Ok((updates, lifecycle));
            }
            if packet.id == CSpawnEntity::to_id(CURRENT_MC_VERSION)
                && payload.get_var_int()?.0 == rider_id
            {
                lifecycle.push(packet.id);
                updates.clear();
            } else if packet.id == CRemoveEntities::to_id(CURRENT_MC_VERSION) {
                for _ in 0..payload.get_var_int()?.0 {
                    if payload.get_var_int()?.0 == rider_id {
                        lifecycle.push(packet.id);
                        updates.clear();
                        break;
                    }
                }
            }
            if packet.id == CSetEquipment::to_id(CURRENT_MC_VERSION) {
                let packet = CSetEquipment::read(&mut payload, &CURRENT_MC_VERSION)?;
                if packet.entity_id.0 == rider_id {
                    assert_ne!(
                        lifecycle.last(),
                        Some(&CRemoveEntities::to_id(CURRENT_MC_VERSION)),
                        "equipment arrived after removal of rider {rider_id}"
                    );
                    updates.extend(
                        packet
                            .equipment
                            .into_iter()
                            .map(|(slot, stack)| (slot, stack.0.into_owned())),
                    );
                }
            }
        }
    })
    .await?
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairingEquipmentChange {
    Replace,
    NestedReplace,
    ViewerOverride,
    Wear,
    Break,
    Retry,
    RePair,
    Armor,
    Remove,
    RemoveOnSpawn,
}

struct DetachOnPairingEquipment {
    change: PairingEquipmentChange,
    pig: Arc<PigEntity>,
    boat: Arc<BoatEntity>,
    called: AtomicBool,
    observations: std::sync::atomic::AtomicU32,
}

impl DetachOnPairingEquipment {
    fn change_equipment(&self, event: &mut PacketSentEvent) {
        use crate::entity::mob::Mob;
        use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
        let rider = self.pig.get_entity();
        let mob = self.pig.get_mob_entity();
        match self.change {
            PairingEquipmentChange::Wear | PairingEquipmentChange::Break => {
                assert!(mob.living_entity.is_blocking());
                mob.living_entity.damage_with_context(
                    self.pig.as_ref(),
                    10.0,
                    pumpkin_data::damage::DamageType::MOB_ATTACK,
                    Some(CENTER.add_raw(0.0, 0.0, 1.0)),
                    None,
                    None,
                );
            }
            PairingEquipmentChange::Armor => {
                mob.set_item_slot(
                    &EquipmentSlot::HEAD,
                    ItemStack::new(1, &Item::DIAMOND_HELMET),
                );
            }
            PairingEquipmentChange::Retry => {}
            PairingEquipmentChange::Remove | PairingEquipmentChange::RemoveOnSpawn => {
                if event.player.client.bedrock().is_some() {
                    Self::append_bedrock_removal_extras(event, rider.entity_id);
                } else {
                    // Re-emit the spawn as a plugin replacement before the queued removal.
                    event.cancelled = true;
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                }
                rider.remove();
            }
            PairingEquipmentChange::RePair => {
                mob.set_item_slot(
                    &EquipmentSlot::MAIN_HAND,
                    ItemStack::new(1, &Item::DIAMOND_SWORD),
                );
                let world = rider.world.load_full();
                if let Some(tracked) = world.entity_tracker.get_tracked_entity(rider.entity_id) {
                    tracked.remove_player(&event.player);
                    tracked.update_player(&event.player, &world);
                }
            }
            PairingEquipmentChange::Replace
            | PairingEquipmentChange::NestedReplace
            | PairingEquipmentChange::ViewerOverride => {
                mob.set_item_slot(
                    &EquipmentSlot::MAIN_HAND,
                    ItemStack::new(1, &Item::DIAMOND_SWORD),
                );
                if self.change == PairingEquipmentChange::Replace
                    && event.player.client.java().is_some()
                {
                    Self::append_viewer_equipment(
                        event,
                        rider.entity_id,
                        &[
                            (EquipmentSlot::MAIN_HAND, &Item::STICK),
                            (EquipmentSlot::OFF_HAND, &Item::CARROT),
                            (EquipmentSlot::HEAD, &Item::GOLDEN_HELMET),
                        ],
                    );
                }
            }
        }
    }

    fn append_bedrock_removal_extras(event: &mut PacketSentEvent, actor_id: i32) {
        use pumpkin_protocol::{
            bedrock::client::{CSetActorMotion, mob_armor_equipment::CMobArmorEquipment},
            bedrock::network_item::NetworkItemStackDescriptor,
            packet::Packet,
            serial::PacketWrite,
        };
        let armor = CMobArmorEquipment {
            target_runtime_id: (actor_id as u64).into(),
            head: NetworkItemStackDescriptor::default(),
            chest: NetworkItemStackDescriptor::default(),
            legs: NetworkItemStackDescriptor::default(),
            feet: NetworkItemStackDescriptor::default(),
            body: NetworkItemStackDescriptor::default(),
        };
        let marker = CSetActorMotion {
            target_runtime_id: u64::MAX.into(),
            motion: Vector3::default(),
            tick: 0u64.into(),
        };
        let mut stale = Vec::new();
        let mut unrelated = Vec::new();
        assert!(armor.write(&mut stale).is_ok());
        assert!(marker.write(&mut unrelated).is_ok());
        event
            .extra_packets
            .push((CMobArmorEquipment::PACKET_ID, stale.into()));
        event
            .extra_packets
            .push((CSetActorMotion::PACKET_ID, unrelated.into()));
    }

    fn is_target(&self, event: &PacketSentEvent, rider_id: i32) -> bool {
        use pumpkin_protocol::{
            bedrock::client::{CAddActor, CMobEquipment, mob_armor_equipment::CMobArmorEquipment},
            codec::{var_long::VarLong, var_ulong::VarULong},
            java::client::play::{CHeadRot, CSetEquipment, CSpawnEntity},
            packet::Packet,
            serial::PacketRead,
        };
        if event.player.client.bedrock().is_some() {
            if self.change == PairingEquipmentChange::RemoveOnSpawn {
                event.packet_id == CAddActor::PACKET_ID
                    && VarLong::read(&mut event.payload.as_ref())
                        .is_ok_and(|id| id.0 == i64::from(rider_id))
            } else {
                event.packet_id
                    == if self.change == PairingEquipmentChange::Armor {
                        CMobArmorEquipment::PACKET_ID
                    } else {
                        CMobEquipment::PACKET_ID
                    }
                    && VarULong::read(&mut event.payload.as_ref())
                        .is_ok_and(|id| id.0 == rider_id as u64)
            }
        } else {
            let packet = match self.change {
                PairingEquipmentChange::RePair => CHeadRot::to_id(CURRENT_MC_VERSION),
                PairingEquipmentChange::RemoveOnSpawn => CSpawnEntity::to_id(CURRENT_MC_VERSION),
                _ => CSetEquipment::to_id(CURRENT_MC_VERSION),
            };
            event.packet_id == packet
                && event
                    .payload
                    .as_ref()
                    .get_var_int()
                    .is_ok_and(|id| id.0 == rider_id)
        }
    }

    fn append_viewer_equipment(
        event: &mut PacketSentEvent,
        rider_id: i32,
        slots: &[(
            pumpkin_data::data_component_impl::EquipmentSlot,
            &'static pumpkin_data::item::Item,
        )],
    ) {
        use pumpkin_data::item_stack::ItemStack;
        use pumpkin_protocol::java::client::play::CSetEquipment;
        use pumpkin_protocol::{ClientPacket, codec::item_stack_seralizer::ItemStackSerializer};
        let extra = CSetEquipment::new(
            rider_id.into(),
            slots
                .iter()
                .map(|(slot, item)| {
                    (
                        slot.discriminant(),
                        ItemStackSerializer::from(ItemStack::new(1, item)),
                    )
                })
                .collect(),
        );
        let mut payload = Vec::new();
        assert!(
            extra
                .write_packet_data(&mut payload, &CURRENT_MC_VERSION)
                .is_ok()
        );
        event.extra_packets.push((event.packet_id, payload.into()));
    }
}

impl EventRwHandler<PacketSentEvent> for DetachOnPairingEquipment {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::mob::Mob;
        use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
        use pumpkin_protocol::java::client::play::{CSetEquipment, CSpawnEntity};

        Box::pin(async move {
            let rider = self.pig.get_entity();
            // The old viewer's equipment can precede its ordered removal on the writer.
            if self.change == PairingEquipmentChange::RePair
                && event.packet_id == CSpawnEntity::to_id(CURRENT_MC_VERSION)
                && event
                    .payload
                    .as_ref()
                    .get_var_int()
                    .is_ok_and(|id| id.0 == rider.entity_id)
            {
                self.observations.fetch_add(1, Ordering::Relaxed);
                return;
            }
            if self.change == PairingEquipmentChange::RePair
                && event.packet_id == CSetEquipment::to_id(CURRENT_MC_VERSION)
                && event
                    .payload
                    .as_ref()
                    .get_var_int()
                    .is_ok_and(|id| id.0 == rider.entity_id)
                && self
                    .observations
                    .compare_exchange(2, 3, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                Self::append_viewer_equipment(
                    event,
                    rider.entity_id,
                    &[(EquipmentSlot::MAIN_HAND, &Item::CARROT)],
                );
                return;
            }
            if !self.is_target(event, rider.entity_id) {
                return;
            }
            if self.change == PairingEquipmentChange::Retry {
                let attempt = self.observations.fetch_add(1, Ordering::Relaxed);
                if let Some(item) = [&Item::DIAMOND_SWORD, &Item::CARROT].get(attempt as usize) {
                    self.pig
                        .get_mob_entity()
                        .living_entity
                        .entity_equipment
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .put(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, item));
                }
            }
            if !self.called.swap(true, Ordering::Relaxed) {
                assert!(rider.has_vehicle(), "{:?}", self.change);
                // Only Bedrock invokes the observer inline. Java's writer can run
                // while the enqueueing thread still holds the snapshot lock.
                if event.player.client.bedrock().is_some() {
                    assert!(
                        self.pig
                            .get_mob_entity()
                            .living_entity
                            .entity_equipment
                            .try_lock()
                            .is_ok(),
                        "{:?}",
                        self.change
                    );
                }
                self.boat.get_entity().remove_passenger(rider.entity_id);
                self.change_equipment(event);
            } else if matches!(
                self.change,
                PairingEquipmentChange::NestedReplace | PairingEquipmentChange::ViewerOverride
            ) && self.observations.fetch_add(1, Ordering::Relaxed) == 0
            {
                if self.change == PairingEquipmentChange::NestedReplace {
                    self.pig
                        .get_mob_entity()
                        .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::CARROT));
                } else {
                    event.cancelled = true;
                    Self::append_viewer_equipment(
                        event,
                        rider.entity_id,
                        &[(EquipmentSlot::MAIN_HAND, &Item::CARROT)],
                    );
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_pairing_equipment_observer_can_dismount_the_rider() -> TestResult {
    for change in [
        PairingEquipmentChange::Replace,
        PairingEquipmentChange::NestedReplace,
        PairingEquipmentChange::Armor,
        PairingEquipmentChange::Retry,
        PairingEquipmentChange::Break,
        PairingEquipmentChange::Remove,
        PairingEquipmentChange::RemoveOnSpawn,
    ] {
        assert_bedrock_pairing_equipment(change).await?;
    }
    Ok(())
}

async fn assert_bedrock_pairing_equipment(change: PairingEquipmentChange) -> TestResult {
    use crate::entity::mob::Mob;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(boat.clone());
    world.spawn_entity(pig.clone());
    let rider = pig.get_entity();
    boat.get_entity().add_passenger(boat.clone(), pig.clone());
    let (slot, initial_uid) = equip_bedrock_pairing_rider(&pig, change)?;
    let tracked = world
        .entity_tracker
        .get_tracked_entity(rider.entity_id)
        .ok_or("tracker")?;
    assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
    viewer
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(chunk);
    let observer = Arc::new(DetachOnPairingEquipment {
        pig: pig.clone(),
        boat: boat.clone(),
        change,
        called: AtomicBool::new(false),
        observations: std::sync::atomic::AtomicU32::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    if change == PairingEquipmentChange::Retry {
        tracked.last_section_pos.store(Vector3::new(32, 0, 32));
        world.entity_tracker.update_all(&world);
        assert_eq!(observer.observations.load(Ordering::Relaxed), 2);
        world.entity_tracker.update_all(&world);
        assert_eq!(observer.observations.load(Ordering::Relaxed), 3);
    } else if matches!(
        change,
        PairingEquipmentChange::Remove | PairingEquipmentChange::RemoveOnSpawn
    ) {
        run_chunk_pairing(world.clone(), viewer, chunk).await?;
        assert!(rider.is_removed() && observer.called.load(Ordering::Relaxed));
        assert!(
            world
                .entity_tracker
                .get_tracked_entity(rider.entity_id)
                .is_none()
        );
        let wire = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
        assert_eq!(wire.spawned, change == PairingEquipmentChange::Remove);
        assert_eq!(wire.last_equipment_id, None);
        assert_eq!(wire.armor_updates, 0);
        assert!(wire.pairing_marker);
        world.level.shutdown().await;
        return Ok(());
    } else {
        tracked.update_player(&viewer, &world);
    }
    assert!(observer.called.load(Ordering::Relaxed));
    assert!(!rider.has_vehicle());
    assert!(!boat.get_entity().has_passenger(rider.entity_id));
    let metadata = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
    let equipped = pig
        .get_mob_entity()
        .living_entity
        .entity_equipment
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&slot);
    if change == PairingEquipmentChange::NestedReplace {
        use pumpkin_data::attributes::Attributes;
        let living = &pig.get_mob_entity().living_entity;
        assert_eq!(
            living
                .get_attribute_value(&Attributes::ATTACK_DAMAGE)
                .to_bits(),
            living
                .get_attribute_base(&Attributes::ATTACK_DAMAGE)
                .to_bits()
        );
    }
    assert_bedrock_pairing_equipment_wire(&metadata, &equipped, initial_uid, change)?;
    world.level.shutdown().await;
    Ok(())
}

fn equip_bedrock_pairing_rider(
    pig: &PigEntity,
    change: PairingEquipmentChange,
) -> Result<
    (
        pumpkin_data::data_component_impl::EquipmentSlot,
        std::num::NonZeroI32,
    ),
    Box<dyn std::error::Error>,
> {
    use crate::entity::mob::Mob;
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};

    let (slot, item) = match change {
        PairingEquipmentChange::Armor => (EquipmentSlot::HEAD, &Item::GOLDEN_HELMET),
        PairingEquipmentChange::Break => (EquipmentSlot::MAIN_HAND, &Item::SHIELD),
        _ => (EquipmentSlot::MAIN_HAND, &Item::DIAMOND_SWORD),
    };
    let mut initial = ItemStack::new(1, item);
    let mob = pig.get_mob_entity();
    if change == PairingEquipmentChange::Break {
        initial.set_damage(initial.get_max_damage().ok_or("shield durability")? - 1);
        mob.living_entity.set_active_hand(
            pumpkin_util::Hand::Right,
            initial.clone(),
            initial.get_max_use_time() - 20,
        );
    }
    let uid = initial.uid;
    mob.set_item_slot(&slot, initial);
    Ok((slot, uid))
}

async fn run_chunk_pairing(
    world: Arc<World>,
    viewer: Arc<crate::entity::player::Player>,
    chunk: Vector2<i32>,
) -> TestResult {
    let (finished, done) = tokio::sync::oneshot::channel();
    let pairing = std::thread::spawn(move || {
        world
            .entity_tracker
            .update_player_chunks(&viewer, &world, &[chunk]);
        let _ = finished.send(());
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), done).await??;
    pairing.join().map_err(|_| "Chunk pairing panicked")?;
    Ok(())
}

fn assert_bedrock_pairing_equipment_wire(
    metadata: &BedrockSeatMetadata,
    equipped: &pumpkin_data::item_stack::ItemStack,
    initial_uid: std::num::NonZeroI32,
    change: PairingEquipmentChange,
) -> TestResult {
    use pumpkin_data::item::Item;
    use pumpkin_protocol::bedrock::{
        client::set_actor_data::entity_data_flag::RIDING, network_item::NetworkItemStackDescriptor,
    };

    let flags = metadata.flags.ok_or("detached flags")?;
    assert_eq!(flags & (1i64 << RIDING), 0);
    if change == PairingEquipmentChange::Break {
        assert!(equipped.is_empty());
        assert_eq!(metadata.last_equipment_id, Some(0));
        assert_eq!(metadata.empty_equipment_updates, 1);
    } else if change == PairingEquipmentChange::Armor {
        assert_eq!(equipped.item, &Item::DIAMOND_HELMET);
        assert_eq!(metadata.armor_updates, 1);
        let expected = NetworkItemStackDescriptor::from(equipped);
        assert_eq!(
            metadata.last_head_equipment,
            Some((expected.id, expected.net_id))
        );
    } else {
        let expected_item = if matches!(
            change,
            PairingEquipmentChange::Retry | PairingEquipmentChange::NestedReplace
        ) {
            &Item::CARROT
        } else {
            &Item::DIAMOND_SWORD
        };
        assert_eq!(equipped.item, expected_item);
        assert_ne!(initial_uid, equipped.uid);
        let expected = NetworkItemStackDescriptor::from(equipped);
        assert_eq!(metadata.last_equipment_id, Some(expected.id));
        assert_eq!(metadata.last_equipment_uid, expected.net_id);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pairing_keeps_the_replacement_and_the_unchanged_equipment() -> TestResult {
    for change in [
        PairingEquipmentChange::Replace,
        PairingEquipmentChange::NestedReplace,
        PairingEquipmentChange::ViewerOverride,
        PairingEquipmentChange::Wear,
        PairingEquipmentChange::Break,
        PairingEquipmentChange::RePair,
        PairingEquipmentChange::RemoveOnSpawn,
    ] {
        assert_java_pairing_equipment(change).await?;
    }
    Ok(())
}

async fn assert_java_pairing_equipment(change: PairingEquipmentChange) -> TestResult {
    use crate::entity::mob::Mob;
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};
    use pumpkin_protocol::java::client::play::{CKeepAlive, CRemoveEntities, CSpawnEntity};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = Vector2::new(0, 0);
    let (viewer, peer) = java_equipment_watcher(&server, &world)?;
    let client = viewer.client.java().ok_or("Java viewer")?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    let rider = pig.get_entity();
    world.spawn_entity(boat.clone());
    world.spawn_entity(pig.clone());
    boat.get_entity().add_passenger(boat.clone(), pig.clone());
    let mob = pig.get_mob_entity();
    if matches!(
        change,
        PairingEquipmentChange::Wear | PairingEquipmentChange::Break
    ) {
        let mut shield = ItemStack::new(1, &Item::SHIELD);
        if change == PairingEquipmentChange::Break {
            shield.set_damage(shield.get_max_damage().ok_or("shield durability")? - 1);
        }
        let duration = shield.get_max_use_time() - 20;
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, shield.clone());
        mob.living_entity
            .set_active_hand(pumpkin_util::Hand::Right, shield, duration);
    } else {
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::STICK));
    }
    mob.set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::new(1, &Item::APPLE));
    let tracked = world
        .entity_tracker
        .get_tracked_entity(rider.entity_id)
        .ok_or("tracker")?;
    assert!(!tracked.is_seen_by(&viewer.gameprofile.id), "{change:?}");
    viewer
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(chunk);
    let observer = Arc::new(DetachOnPairingEquipment {
        pig: pig.clone(),
        boat: boat.clone(),
        change,
        called: AtomicBool::new(false),
        observations: std::sync::atomic::AtomicU32::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    tracked.update_player(&viewer, &world);
    java_writer_fence(client).await?;
    if change == PairingEquipmentChange::NestedReplace {
        // The second callback queues the final replacement behind the first marker.
        java_writer_fence(client).await?;
    }
    assert!(observer.called.load(Ordering::Relaxed), "{change:?}");
    assert!(!rider.has_vehicle(), "{change:?}");
    assert!(
        !boat.get_entity().has_passenger(rider.entity_id),
        "{change:?}"
    );
    assert!(client.try_send_packet(&CKeepAlive::new(73)), "{change:?}");
    let (wire, lifecycle) = read_equipment_updates(peer, rider.entity_id).await?;
    let spawn = CSpawnEntity::to_id(CURRENT_MC_VERSION);
    let removal = CRemoveEntities::to_id(CURRENT_MC_VERSION);
    if change == PairingEquipmentChange::RemoveOnSpawn {
        assert!(rider.is_removed(), "{change:?}");
        assert_eq!(lifecycle, [spawn, removal], "{change:?}");
        assert!(wire.is_empty(), "{change:?}");
        world.level.shutdown().await;
        return Ok(());
    }
    if change == PairingEquipmentChange::RePair {
        assert_eq!(lifecycle, [spawn, removal, spawn], "{change:?}");
    } else {
        assert_eq!(lifecycle, [spawn], "{change:?}");
    }
    assert_java_equipment_wire(&wire, &mob.living_entity, change)?;
    world.level.shutdown().await;
    Ok(())
}

fn assert_java_equipment_wire(
    wire: &[(i8, pumpkin_data::item_stack::ItemStack)],
    living: &crate::entity::living::LivingEntity,
    change: PairingEquipmentChange,
) -> TestResult {
    use pumpkin_data::{attributes::Attributes, data_component_impl::EquipmentSlot, item::Item};
    let last_stack = |slot: &EquipmentSlot| {
        wire.iter()
            .rev()
            .find(|(id, _)| *id == slot.discriminant())
            .map(|(_, stack)| stack)
    };
    let last_item = |slot: &EquipmentSlot| last_stack(slot).map(|stack| stack.item);
    let off_hand = if change == PairingEquipmentChange::Replace {
        &Item::CARROT
    } else {
        &Item::APPLE
    };
    assert_eq!(
        last_item(&EquipmentSlot::OFF_HAND),
        Some(off_hand),
        "{change:?}"
    );
    assert_eq!(mob_offhand(living).item, &Item::APPLE, "{change:?}");
    if change == PairingEquipmentChange::Wear {
        let main = living
            .entity_equipment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&EquipmentSlot::MAIN_HAND);
        assert_eq!(main.get_damage(), 11, "{change:?}");
        let delivered = last_stack(&EquipmentSlot::MAIN_HAND).ok_or("shield update")?;
        assert!(
            delivered.are_equal(&main),
            "{change:?}: received damage {}, expected {}",
            delivered.get_damage(),
            main.get_damage()
        );
    } else if change == PairingEquipmentChange::Break {
        let clears = wire
            .iter()
            .filter(|(slot, stack)| {
                *slot == EquipmentSlot::MAIN_HAND.discriminant() && stack.is_empty()
            })
            .count();
        assert_eq!(clears, 1, "{change:?}");
    } else {
        let main = if matches!(
            change,
            PairingEquipmentChange::NestedReplace
                | PairingEquipmentChange::ViewerOverride
                | PairingEquipmentChange::RePair
        ) {
            &Item::CARROT
        } else {
            &Item::DIAMOND_SWORD
        };
        assert_eq!(
            last_item(&EquipmentSlot::MAIN_HAND),
            Some(main),
            "{change:?}"
        );
        if change == PairingEquipmentChange::NestedReplace
            || change == PairingEquipmentChange::ViewerOverride
        {
            let equipped = living
                .entity_equipment
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&EquipmentSlot::MAIN_HAND);
            let damage = living.get_attribute_value(&Attributes::ATTACK_DAMAGE);
            let base = living.get_attribute_base(&Attributes::ATTACK_DAMAGE);
            if change == PairingEquipmentChange::NestedReplace {
                assert_eq!(equipped.item, &Item::CARROT, "{change:?}");
                assert_eq!(damage.to_bits(), base.to_bits(), "{change:?}");
            } else {
                assert_eq!(equipped.item, &Item::DIAMOND_SWORD, "{change:?}");
                assert!(damage > base, "{change:?}");
            }
        }
        if change == PairingEquipmentChange::Replace {
            assert_eq!(
                last_item(&EquipmentSlot::HEAD),
                Some(&Item::GOLDEN_HELMET),
                "{change:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_keeps_baby_scale_after_nested_age_callbacks() -> TestResult {
    use crate::entity::ageable::AgeableMob;
    use pumpkin_protocol::{
        bedrock::client::set_actor_data::{CSetActorData, entity_data_flag, entity_data_key},
        codec::var_ulong::VarULong,
        packet::Packet,
    };
    use std::sync::atomic::AtomicU8;
    struct ChangeAge(Arc<PigEntity>, AtomicU8);
    impl EventRwHandler<PacketSentEvent> for ChangeAge {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let rider = self.0.get_entity();
                if event.packet_id != CSetActorData::PACKET_ID {
                    return;
                }
                let has = |key| {
                    CSetActorData::updates_key(
                        &event.payload,
                        VarULong(rider.entity_id as u64),
                        pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                        key,
                    )
                    .unwrap_or(false)
                };
                if has(entity_data_key::WIDTH)
                    && self.0.is_baby()
                    && self
                        .1
                        .compare_exchange(0, 1, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                {
                    self.0.set_baby(false);
                    self.1.store(2, Ordering::Relaxed);
                } else if has(entity_data_key::SCALE)
                    && self
                        .1
                        .compare_exchange(2, 3, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                {
                    assert!(!self.0.is_baby());
                    self.0.set_baby(true);
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    viewer
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(chunk);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(boat.clone());
    world.spawn_entity(pig.clone());
    boat.get_entity().add_passenger(boat.clone(), pig.clone());
    while packets.try_recv().is_ok() {}
    let observer = Arc::new(ChangeAge(pig.clone(), AtomicU8::new(0)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    pig.set_baby(true);
    let rider = pig.get_entity();
    assert_mounted(boat.get_entity(), rider);
    assert!(pig.is_baby());
    assert_eq!(observer.1.load(Ordering::Relaxed), 3);
    let meta = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?;
    let flags = meta.flags.ok_or("flags")?;
    assert_ne!(flags & (1i64 << entity_data_flag::BABY), 0);
    assert_ne!(flags & (1i64 << entity_data_flag::RIDING), 0);
    assert_eq!(meta.width.map(f32::to_bits), Some(rider.width().to_bits()));
    assert_eq!(
        meta.height.map(f32::to_bits),
        Some(rider.height().to_bits())
    );
    assert_eq!(
        meta.scale.map(f32::to_bits),
        Some(0.5f32.to_bits()),
        "Baby scale after nested adult and baby callbacks"
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_viewer_gets_current_dismount_flags_after_observer_changes_them() -> TestResult {
    for changes in [1, 2] {
        assert_bedrock_dismount_flags_after_observer_changes(changes).await?;
    }
    Ok(())
}

struct ChangeAiOnDismountFlags {
    pig: Arc<PigEntity>,
    changes: u8,
    late_viewer: Option<Arc<crate::entity::player::Player>>,
    observed: std::sync::atomic::AtomicU8,
}

impl EventRwHandler<PacketSentEvent> for ChangeAiOnDismountFlags {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::mob::Mob;
        use pumpkin_protocol::{
            bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
            codec::var_ulong::VarULong,
            packet::Packet,
        };

        Box::pin(async move {
            let rider = self.pig.get_entity();
            if event.packet_id == CSetActorData::PACKET_ID
                && CSetActorData::updates_key(
                    &event.payload,
                    VarULong(rider.entity_id as u64),
                    pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                    entity_data_key::FLAGS,
                )
                .unwrap_or(false)
            {
                let count = self.observed.fetch_add(1, Ordering::Relaxed);
                if count < self.changes {
                    assert!(!rider.has_vehicle());
                    if count == 0
                        && let Some(viewer) = &self.late_viewer
                    {
                        let world = rider.world.load_full();
                        let Some(tracked) =
                            world.entity_tracker.get_tracked_entity(rider.entity_id)
                        else {
                            panic!("Rider must remain tracked during dismount");
                        };
                        assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
                        mark_origin_chunk_sent(viewer);
                        tracked.update_player(viewer, &world);
                        assert!(tracked.is_seen_by(&viewer.gameprofile.id));
                    }
                    self.pig.get_mob_entity().set_no_ai(count.is_multiple_of(2));
                }
            }
        })
    }
}

async fn assert_bedrock_dismount_flags_after_observer_changes(changes: u8) -> TestResult {
    use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag;
    use std::sync::atomic::AtomicU8;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let (viewer, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let late = if changes == 1 {
        Some(bedrock_rider(&server, &world, "Notch").await?)
    } else {
        None
    };
    viewer
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(chunk);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(boat.clone());
    world.spawn_entity(pig.clone());
    let rider = pig.get_entity();
    boat.get_entity().add_passenger(boat.clone(), pig.clone());
    let before = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?
        .flags
        .ok_or("Missing mounted flags")?;
    let riding = 1i64 << entity_data_flag::RIDING;
    assert_ne!(before & riding, 0);
    let observer = Arc::new(ChangeAiOnDismountFlags {
        pig: pig.clone(),
        changes,
        late_viewer: late.as_ref().map(|(viewer, _)| viewer.clone()),
        observed: AtomicU8::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    boat.get_entity().remove_passenger(rider.entity_id);
    assert!(!rider.has_vehicle());
    assert!(!boat.get_entity().has_passenger(rider.entity_id));
    let mut latest = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?.flags;
    if changes == 2 {
        assert_eq!(observer.observed.load(Ordering::Relaxed), 2);
        assert!(latest.is_none());
        world.entity_tracker.update_all(&world);
        latest = read_bedrock_seat_metadata(&mut packets, rider.entity_id)?.flags;
    }
    let effective = latest.unwrap_or(before);
    assert_eq!(
        effective & riding,
        0,
        "Detached viewer must see RIDING clear"
    );
    assert_eq!(
        effective & (1i64 << entity_data_flag::NO_AI) != 0,
        changes == 1
    );
    if let Some((_, mut late_packets)) = late {
        let late_flags = read_bedrock_seat_metadata(&mut late_packets, rider.entity_id)?.flags;
        assert_eq!(late_flags, Some(effective));
    }
    assert_eq!(observer.observed.load(Ordering::Relaxed), 3);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_boat_mount_evaluates_riding_criteria_for_both_players() -> TestResult {
    use crate::entity::player::advancement::{
        ActiveCriterionListener, AdvancementProgress,
        predicate::{CriterionConditions, EntityPredicate, TagOrIdMatcher},
    };
    use pumpkin_data::{advancement::Advancement, item_stack::ItemStack};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (first, _first_peer) = java_rider(&server, &world, "Notch")?;
    let (second, _second_peer) = java_rider(&server, &world, "jeb_")?;
    first.get_entity().set_pos(CENTER);
    second.get_entity().set_pos(CENTER);
    let boat = BoatEntity::new(Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT));
    let boat = Arc::new(boat);
    world.spawn_entity(boat.clone());
    assert!(boat.interact(&first, &mut ItemStack::EMPTY.clone()));
    assert_mounted(boat.get_entity(), first.get_entity());

    let advancement = Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;
    let listener = ActiveCriterionListener {
        advancement,
        criterion: advancement.criteria[0],
        conditions: Arc::new(CriterionConditions::StartedRiding(Some(EntityPredicate {
            vehicle_type: Some(TagOrIdMatcher {
                patterns: vec!["minecraft:oak_boat".into()],
            }),
            passenger_type: Some(TagOrIdMatcher {
                patterns: vec!["minecraft:player".into()],
            }),
            ..EntityPredicate::default()
        }))),
    };
    for player in [&first, &second] {
        let mut advancements = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        advancements.set_player(player);
        assert!(!advancements.progress.map.contains_key(advancement));
        advancements
            .active_listeners
            .insert("minecraft:started_riding", vec![listener.clone()]);
    }
    assert!(boat.interact(&second, &mut ItemStack::EMPTY.clone()));
    assert_mounted(boat.get_entity(), second.get_entity());
    for player in [&first, &second] {
        let advancements = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(
            advancements
                .progress
                .map
                .get(advancement)
                .is_some_and(AdvancementProgress::is_done)
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_third_boat_passenger_can_grant_the_goat_advancement() -> TestResult {
    use crate::entity::player::advancement::{
        ActiveCriterionListener, AdvancementProgress, predicate::CriterionConditions,
    };
    use pumpkin_data::{advancement::Advancement, item_stack::ItemStack};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(CENTER);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    assert!(boat.interact(&player, &mut ItemStack::EMPTY.clone()));
    let advancement = Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;
    let already_awarded = {
        let mut advancements = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        advancements.set_player(&player);
        let criterion = &advancement.criteria_definitions[0];
        advancements.active_listeners.insert(
            "minecraft:started_riding",
            vec![ActiveCriterionListener {
                advancement,
                criterion: criterion.name,
                conditions: Arc::new(CriterionConditions::from(criterion.conditions)),
            }],
        );
        advancements
            .progress
            .map
            .get(advancement)
            .is_some_and(AdvancementProgress::is_done)
    };
    assert!(!already_awarded);
    let has_advancement = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .progress
            .map
            .get(advancement)
            .is_some_and(AdvancementProgress::is_done)
    };
    let carrier = boat.get_entity();
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(pig.clone()));
    assert!(carrier.add_passenger_forced(boat.clone(), pig));
    assert!(!has_advancement());

    let goat =
        crate::entity::r#type::from_type(&EntityType::GOAT, CENTER, &world, uuid::Uuid::new_v4());
    assert!(world.spawn_entity(goat.clone()));
    assert!(carrier.add_passenger_forced(boat.clone(), goat.clone()));
    assert_mounted(carrier, goat.get_entity());
    assert!(has_advancement());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalidated_boat_mount_does_not_grant_an_advancement_to_another_rider() -> TestResult {
    use pumpkin_data::{advancement::Advancement, item_stack::ItemStack};

    struct DismountDuringMount {
        boat: Arc<BoatEntity>,
        rider_id: i32,
    }

    impl EventRwHandler<GenericGameEvent> for DismountDuringMount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::EntityMount.name() {
                    self.boat.get_entity().remove_passenger(self.rider_id);
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(CENTER);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    assert!(boat.interact(&player, &mut ItemStack::EMPTY.clone()));
    let advancement = Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;
    listen_for_saved_riding_criterion(&player, advancement);
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(pig.clone()));
    let pig_id = pig.get_entity().entity_id;
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            Arc::new(DismountDuringMount {
                boat: boat.clone(),
                rider_id: pig_id,
            }),
            EventPriority::Normal,
            None,
        );

    let carrier = boat.get_entity();
    assert!(!carrier.add_passenger_forced(boat.clone(), pig.clone()));
    assert!(!carrier.has_passenger(pig_id));
    assert!(!pig.get_entity().has_vehicle());
    assert_mounted(carrier, player.get_entity());
    assert!(
        !player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .progress
            .map
            .contains_key(advancement)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn animal_mount_triggers_riding_criteria_only_once() -> TestResult {
    use crate::plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent;
    use pumpkin_data::advancement::Advancement;

    struct ListenAfterAward;

    impl EventRwHandler<PlayerAdvancementDoneEvent> for ListenAfterAward {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerAdvancementDoneEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.advancement_id
                    == Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT
                        .id
                        .to_string()
                {
                    // This listener must only see a subsequent mount.
                    listen_for_saved_riding_criterion(
                        &event.player,
                        Advancement::NETHER_RIDE_STRIDER,
                    );
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(pig.clone()));
    let first = Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;
    listen_for_saved_riding_criterion(&player, first);
    server.plugin_manager.register_blocking(
        Arc::new(ListenAfterAward),
        EventPriority::Normal,
        None,
    );

    assert!(
        pig.get_entity()
            .add_passenger_forced(pig.clone(), player.clone())
    );
    let listening_for_next_mount = {
        let advancements = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(advancements.progress.map.contains_key(first));
        let next = Advancement::NETHER_RIDE_STRIDER;
        assert!(!advancements.progress.map.contains_key(next));
        advancements.active_listeners["minecraft:started_riding"]
            .iter()
            .any(|listener| listener.advancement == next)
    };
    assert!(listening_for_next_mount);
    world.level.shutdown().await;
    Ok(())
}

struct DetachBranchOnAdvancement {
    root: Arc<BoatEntity>,
    branch_id: i32,
    player_id: i32,
}

impl
    EventRwHandler<
        crate::plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent,
    > for DetachBranchOnAdvancement
{
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.player_id {
                self.root.get_entity().remove_passenger(self.branch_id);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn riding_advancement_skips_a_branch_detached_by_an_earlier_award() -> TestResult {
    use pumpkin_data::advancement::Advancement;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (first, _first_peer) = java_rider(&server, &world, "Notch")?;
    let (second, _second_peer) = java_rider(&server, &world, "jeb_")?;
    let root = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let branch = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(root.clone()));
    assert!(world.spawn_entity(branch.clone()));
    let carrier = root.get_entity();
    carrier.add_passenger_silently(root.clone(), first.clone());
    carrier.add_passenger_silently(root.clone(), branch.clone());
    branch
        .get_entity()
        .add_passenger_silently(branch.clone(), second.clone());
    assert_mounted(carrier, first.get_entity());
    assert_mounted(carrier, branch.get_entity());
    assert_mounted(branch.get_entity(), second.get_entity());

    let advancement = Advancement::HUSBANDRY_RIDE_A_BOAT_WITH_A_GOAT;
    for player in [&first, &second] {
        listen_for_saved_riding_criterion(player, advancement);
    }
    server.plugin_manager.register_blocking(
        Arc::new(DetachBranchOnAdvancement {
            root: root.clone(),
            branch_id: branch.get_entity().entity_id,
            player_id: first.entity_id(),
        }),
        EventPriority::Normal,
        None,
    );

    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    assert!(world.spawn_entity(pig.clone()));
    assert!(carrier.add_passenger_forced(root.clone(), pig.clone()));
    assert_mounted(carrier, pig.get_entity());
    assert!(!branch.get_entity().has_vehicle());
    assert_mounted(branch.get_entity(), second.get_entity());
    for (player, expected) in [(first, true), (second, false)] {
        let advancements = player
            .advancements
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            advancements.progress.map.contains_key(advancement),
            expected
        );
    }
    world.level.shutdown().await;
    Ok(())
}

struct PreventVehicleDamage;

impl EventRwHandler<crate::plugin::api::events::vehicle::vehicle_damage::VehicleDamageEvent>
    for PreventVehicleDamage
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::vehicle::vehicle_damage::VehicleDamageEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.cancelled = true;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_hands_authority_to_java_rider_mounted_by_paddle_observer() -> TestResult {
    use pumpkin_data::tracked_data::boat::{ID_PADDLE_LEFT, ID_PADDLE_RIGHT};
    use pumpkin_protocol::java::client::play::{CSetEntityMetadata, Metadata};
    use pumpkin_util::math::position::BlockPos;

    struct MountWhenPaddlesClear {
        boat: Arc<BoatEntity>,
        rider: i32,
        cleared_metadata: [Vec<u8>; 2],
        ran: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for MountWhenPaddlesClear {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let hull = self.boat.get_entity();
                let mut payload = event.payload.as_ref();
                if event.packet_id == CSetEntityMetadata::to_id(CURRENT_MC_VERSION)
                    && event.player.entity_id() == self.rider
                    && payload.get_var_int().is_ok_and(|id| id.0 == hull.entity_id)
                    && self
                        .cleared_metadata
                        .iter()
                        .any(|entry| payload == entry.as_slice())
                    && !self.ran.swap(true, Ordering::Relaxed)
                {
                    hull.add_passenger(self.boat.clone(), event.player.clone());
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk_pos = Vector2::new(0, 0);
    let chunk = ChunkData::empty_sync(0, 0);
    let pad = BlockPos::new(7, 64, 8);
    chunk.set_block_absolute_y(7, 63, 8, Block::WATER.default_state.id);
    chunk.set_block_absolute_y(7, 64, 8, Block::LILY_PAD.default_state.id);
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let client = rider.client.java().ok_or("Missing Java rider")?;
    client.player.store(Arc::new(Some(rider.clone())));
    rider.get_entity().set_pos(CENTER);
    watch_vehicle_chunk(&rider)?;

    let start = Vector3::new(10.5, 64.125, 8.5);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        start,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let hull = boat.get_entity();
    boat.set_paddles(true, true);
    hull.send_dirty_entity_data();
    java_writer_fence(client).await?;
    hull.velocity.store(Vector3::new(0.25, -0.2, 0.0));
    let crossing = Vector3::new(6.0, 0.0, 0.0);
    hull.record_vehicle_movement(start - crossing, crossing, crossing);
    let epoch = hull.vehicle_motion_epoch();
    assert!(!rider.get_entity().has_vehicle());
    assert!(boat.get_controlling_passenger().is_none());
    assert_eq!(world.get_block(&pad), &Block::LILY_PAD);
    assert!(!server.plugin_manager.has_handlers::<VehicleMoveEvent>());

    // SynchedEntityData does not impose an order on dirty metadata entries.
    let mut cleared_metadata = [Vec::new(), Vec::new()];
    for (fields, entries) in cleared_metadata.iter_mut().zip([
        [ID_PADDLE_LEFT, ID_PADDLE_RIGHT],
        [ID_PADDLE_RIGHT, ID_PADDLE_LEFT],
    ]) {
        for tracked in entries {
            Metadata::new(tracked, false).write(&mut *fields, &CURRENT_MC_VERSION)?;
        }
        fields.push(255);
    }
    let listener = Arc::new(MountWhenPaddlesClear {
        boat: boat.clone(),
        rider: rider.entity_id(),
        cleared_metadata,
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);

    // Tracked paddles now flush at the end of the tick. Mount through the
    // real writer callback before the next simulation step.
    boat.set_paddles(false, false);
    hull.send_dirty_entity_data();
    java_writer_fence(client).await?;
    assert!(listener.ran.load(Ordering::Relaxed));
    boat.tick(boat.as_ref(), &server);
    assert_mounted(hull, rider.get_entity());
    assert_eq!(hull.pos.load(), start);
    assert_eq!(hull.vehicle_motion_epoch(), epoch);
    assert!(Arc::ptr_eq(&world, &hull.world.load()));
    assert_eq!(hull.velocity.load(), Vector3::default());
    assert_eq!(world.get_block(&pad), &Block::AIR);
    client.player.store(Arc::new(None));
    client.close();
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_interaction_rechecks_submersion_after_mount_listener() -> TestResult {
    use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;
    use pumpkin_data::item_stack::ItemStack;

    struct FloodOnMount {
        chunk: Arc<ChunkData>,
        boat_id: i32,
        flooded: AtomicBool,
    }

    impl EventRwHandler<EntityMountEvent> for FloodOnMount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.mount_id == self.boat_id && !self.flooded.swap(true, Ordering::Relaxed) {
                    self.chunk
                        .set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
                    self.chunk
                        .set_block_absolute_y(8, 65, 8, Block::WATER.default_state.id);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    rider.get_entity().set_pos(CENTER);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let hull = boat.get_entity();
    let observer = Arc::new(FloodOnMount {
        chunk: chunk.clone(),
        boat_id: hull.entity_id,
        flooded: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(observer.clone(), EventPriority::Normal, None);
    assert!(!hull.is_submerged_in_water());
    let mut hand = ItemStack::EMPTY.clone();

    assert!(!boat.interact(&rider, &mut hand));
    assert!(observer.flooded.load(Ordering::Relaxed));
    assert!(hull.is_submerged_in_water());
    assert!(!rider.get_entity().has_vehicle());
    assert!(!hull.has_passengers());

    chunk.set_block_absolute_y(8, 64, 8, Block::AIR.default_state.id);
    chunk.set_block_absolute_y(8, 65, 8, Block::AIR.default_state.id);
    assert!(boat.interact(&rider, &mut hand));
    assert_mounted(hull, rider.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ride_mount_reports_failure_if_mount_listener_vetoes_attachment() -> TestResult {
    use crate::{
        command::CommandSender, plugin::api::events::entity::entity_mount::EntityMountEvent,
    };

    struct VetoMount(AtomicBool);

    impl EventRwHandler<EntityMountEvent> for VetoMount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityMountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _peer) = java_rider(&server, &world, "Notch")?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let observer = Arc::new(VetoMount(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(observer.clone(), EventPriority::Normal, None);
    let source = CommandSender::Console.into_source(&server).with_silent();
    let mount = || {
        server.command_dispatcher.load().execute_input(
            "ride Notch mount @e[type=minecraft:oak_boat,limit=1]",
            &source,
        )
    };

    assert!(mount().is_err());
    assert!(!rider.get_entity().has_vehicle());
    assert!(!boat.get_entity().has_passengers());

    observer.0.store(false, Ordering::Relaxed);
    assert_eq!(mount().map_err(|error| error.message.get_text())?, 1);
    assert_mounted(boat.get_entity(), rider.get_entity());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_is_visible_to_a_nested_spawn_packet_observer() -> TestResult {
    assert_reentrant_boat_placement(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_commits_cooldown_before_pairing_observers() -> TestResult {
    assert_reentrant_boat_placement(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_publishes_remaining_cooldown_after_observers() -> TestResult {
    assert_placement_cooldown_publication(false, CURRENT_MC_VERSION).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_does_not_republish_cleared_cooldown() -> TestResult {
    assert_placement_cooldown_publication(true, CURRENT_MC_VERSION).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_projects_translated_cooldown_packets() -> TestResult {
    assert_placement_cooldown_publication(
        false,
        pumpkin_util::version::JavaMinecraftVersion::V_1_21_4,
    )
    .await
}

const BOAT_PLACEMENT_COOLDOWN_GROUP: &str = "minecraft:test_boat";
const BOAT_PLACEMENT_UNRELATED_COOLDOWN: &str = "minecraft:unrelated";
struct ObserveCooldown {
    clear: bool,
    called: AtomicBool,
    version: pumpkin_util::version::JavaMinecraftVersion,
}
impl EventRwHandler<PacketSentEvent> for ObserveCooldown {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{ClientPacket, java::client::play::CItemCooldown};
        Box::pin(async move {
            let packet_id = if self.version == CURRENT_MC_VERSION {
                CItemCooldown::to_id(self.version)
            } else {
                23 // Java 1.21.4 packet registry.
            };
            if (event.packet_id == CItemCooldown::to_id(CURRENT_MC_VERSION)
                || event.packet_id == packet_id)
                && !self.called.swap(true, Ordering::Relaxed)
            {
                let encode = |group: &str, ticks: i32| {
                    let mut payload = Vec::new();
                    assert!(
                        CItemCooldown::new(group.to_owned(), ticks.into())
                            .write_packet_data(&mut payload, &self.version)
                            .is_ok()
                    );
                    payload.into()
                };
                if self.clear {
                    event.player.set_item_cooldown("test_boat", 0);
                    // Expiry cleanup can run before the queued clear is projected.
                    event
                        .player
                        .item_cooldowns
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clear();
                } else {
                    event.player.tick_counter.fetch_add(5, Ordering::Relaxed);
                    if self.version != CURRENT_MC_VERSION {
                        event.packet_id = packet_id;
                        event.payload = encode(BOAT_PLACEMENT_COOLDOWN_GROUP, 19);
                    }
                }
                event
                    .extra_packets
                    .push((packet_id, encode("test_boat", 20)));
                event
                    .extra_packets
                    .push((packet_id, encode(BOAT_PLACEMENT_UNRELATED_COOLDOWN, 7)));
            }
        })
    }
}

async fn assert_placement_cooldown_publication(
    clear: bool,
    version: pumpkin_util::version::JavaMinecraftVersion,
) -> TestResult {
    use pumpkin_data::{data_component_impl::UseCooldownImpl, item::Item, item_stack::ItemStack};
    use pumpkin_protocol::java::{
        client::play::{CItemCooldown, CKeepAlive, CSpawnEntity},
        packet_decoder::TCPNetworkDecoder,
    };
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, peer) = java_equipment_watcher(&server, &world)?;
    let client = player.client.java().ok_or("Java player")?;
    client.version.store(version);
    boat_placement_platform(&world);
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    mark_origin_chunk_sent(&player);
    let mut stack = ItemStack::new(1, &Item::OAK_BOAT);
    stack.set_data_component(UseCooldownImpl {
        seconds: 1.0,
        cooldown_group: Some(BOAT_PLACEMENT_COOLDOWN_GROUP.to_owned()),
    });
    player.inventory().set_held_item(stack.clone());
    let observer = Arc::new(ObserveCooldown {
        clear,
        called: AtomicBool::new(false),
        version,
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    server
        .item_registry
        .on_use_with_rotation(&stack, &player, 0.0, 45.0, Hand::Right);
    java_writer_fence(client).await?;
    assert!(observer.called.load(Ordering::Relaxed));
    assert_eq!(boat_placement_actors(&world).len(), 1);
    let expected = if clear { 0 } else { 15 };
    assert_eq!(
        player
            .get_item_cooldown(BOAT_PLACEMENT_COOLDOWN_GROUP)
            .unwrap_or_default(),
        expected
    );
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let updates = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut updates = Vec::new();
        let mut unrelated = Vec::new();
        let mut spawned = false;
        loop {
            let packet = decoder.get_raw_packet().await?;
            if [
                CKeepAlive::to_id(CURRENT_MC_VERSION),
                CKeepAlive::to_id(version),
            ]
            .contains(&packet.id)
            {
                if packet.payload.as_ref().get_i64_be()? == i64::MIN {
                    continue;
                }
                return Ok::<_, Box<dyn std::error::Error>>((updates, unrelated));
            }
            if [
                CSpawnEntity::to_id(CURRENT_MC_VERSION),
                CSpawnEntity::to_id(version),
            ]
            .contains(&packet.id)
            {
                spawned = true;
            }
            let cooldown_packet_id = if version == CURRENT_MC_VERSION {
                CItemCooldown::to_id(version)
            } else {
                23
            };
            if packet.id == cooldown_packet_id {
                assert!(spawned);
                let mut payload = packet.payload.as_ref();
                let length = usize::try_from(payload.get_var_int()?.0)?;
                let (group, mut duration) = payload.split_at(length);
                if matches!(group, b"test_boat" | b"minecraft:test_boat") {
                    updates.push(duration.get_var_int()?.0);
                } else {
                    assert_eq!(group, BOAT_PLACEMENT_UNRELATED_COOLDOWN.as_bytes());
                    unrelated.push(duration.get_var_int()?.0);
                }
            }
        }
    })
    .await??;
    if clear {
        assert_eq!(updates, (vec![0], vec![7]));
    } else {
        assert_eq!(updates, (vec![15, 15], vec![7]));
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_uses_the_same_implicit_and_explicit_cooldown_group() -> TestResult {
    use pumpkin_data::{data_component_impl::UseCooldownImpl, item::Item, item_stack::ItemStack};
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let chunk = boat_placement_platform(&world);
    chunk.set_block_absolute_y(12, 63, 8, Block::STONE.default_state.id);
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let mut implicit = ItemStack::new(1, &Item::OAK_BOAT);
    implicit.set_data_component(UseCooldownImpl::new(1.0, None));
    let mut explicit = implicit.copy_with_count(1);
    explicit.set_data_component(UseCooldownImpl::new(1.0, Some("minecraft:oak_boat".into())));
    let place = |stack: &ItemStack| {
        server
            .item_registry
            .on_use_with_rotation(stack, &player, 0.0, 45.0, Hand::Right);
    };

    player.inventory().set_held_item(implicit.clone());
    place(&implicit);
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert!(player.inventory().held_item().is_empty());

    player
        .get_entity()
        .set_pos(BOAT_PLACEMENT_OFFSET.add_raw(4.0, 0.0, 0.0));
    player.inventory().set_held_item(explicit.clone());
    place(&explicit);
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert_eq!(player.inventory().held_item().uid, explicit.uid);

    player.tick_counter.fetch_add(20, Ordering::Relaxed);
    place(&explicit);
    assert_eq!(boat_placement_actors(&world).len(), 2);
    assert!(player.inventory().held_item().is_empty());
    world.level.shutdown().await;
    Ok(())
}

async fn assert_reentrant_boat_placement(second_platform: bool) -> TestResult {
    use pumpkin_data::{
        data_component_impl::UseCooldownImpl, item::Item, item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_protocol::java::client::play::CSpawnEntity;
    use pumpkin_util::{GameMode, Hand};

    struct PlaceAgain {
        called: AtomicBool,
        second_platform: bool,
    }
    impl EventRwHandler<PacketSentEvent> for PlaceAgain {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSpawnEntity::to_id(CURRENT_MC_VERSION)
                    && !self.called.swap(true, Ordering::Relaxed)
                {
                    if self.second_platform {
                        event
                            .player
                            .get_entity()
                            .set_pos(BOAT_PLACEMENT_OFFSET.add_raw(4.0, 0.0, 0.0));
                    }
                    let stack = event.player.inventory().held_item();
                    server.item_registry.on_use_with_rotation(
                        &stack,
                        &event.player,
                        0.0,
                        45.0,
                        Hand::Right,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let chunk = boat_placement_platform(&world);
    if second_platform {
        chunk.set_block_absolute_y(12, 63, 8, Block::STONE.default_state.id);
    }
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    mark_origin_chunk_sent(&player);
    player.gamemode.store(GameMode::Creative);
    let mut stack = ItemStack::new(1, &Item::OAK_BOAT);
    if second_platform {
        stack.set_data_component(UseCooldownImpl {
            seconds: 1.0,
            cooldown_group: Some("minecraft:test_boat".to_owned()),
        });
    }
    player.inventory().set_held_item(stack.clone());
    let observer = Arc::new(PlaceAgain {
        called: AtomicBool::new(false),
        second_platform,
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    server
        .item_registry
        .on_use_with_rotation(&stack, &player, 0.0, 45.0, Hand::Right);
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    assert!(observer.called.load(Ordering::Relaxed));
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
        1
    );
    if second_platform {
        assert!(player.is_on_cooldown("minecraft:test_boat"));
        player.tick_counter.fetch_add(20, Ordering::Relaxed);
        server
            .item_registry
            .on_use_with_rotation(&stack, &player, 0.0, 45.0, Hand::Right);
        assert_eq!(boat_placement_actors(&world).len(), 2);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_removed_during_initial_pairing_is_not_tracked() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::java::client::play::CSpawnEntity;
    use pumpkin_util::Hand;
    use std::sync::atomic::AtomicI32;

    struct RemoveDuringSpawn(AtomicI32);
    impl EventRwHandler<PacketSentEvent> for RemoveDuringSpawn {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id != CSpawnEntity::to_id(CURRENT_MC_VERSION) {
                    return;
                }
                let world = event.player.world();
                if let Ok(id) = event.payload.as_ref().get_var_int()
                    && let Some(boat) = world.get_entity_by_id(id.0)
                    && boat.get_entity().entity_type == &EntityType::OAK_BOAT
                {
                    self.0.store(id.0, Ordering::Relaxed);
                    world.remove_entity(boat.as_ref());
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    boat_placement_platform(&world);
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    mark_origin_chunk_sent(&player);
    let stack = ItemStack::new(1, &Item::OAK_BOAT);
    player.inventory().set_held_item(stack.clone());
    let observer = Arc::new(RemoveDuringSpawn(AtomicI32::new(-1)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    server
        .item_registry
        .on_use_with_rotation(&stack, &player, 0.0, 45.0, Hand::Right);
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    let id = observer.0.load(Ordering::Relaxed);
    assert_ne!(id, -1);
    assert!(world.get_entity_by_id(id).is_none());
    assert!(!world.entity_tracker.has_entity_with_id(id));
    world.level.shutdown().await;
    Ok(())
}

struct ObserveDispense {
    remove: bool,
    id: std::sync::atomic::AtomicI32,
    dispenser: Arc<crate::block::entities::dispenser::DispenserBlockEntity>,
}
impl EventRwHandler<PacketSentEvent> for ObserveDispense {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_inventory::inventory::Inventory;
        use pumpkin_protocol::java::client::play::CSpawnEntity;
        use pumpkin_util::Hand;

        Box::pin(async move {
            if event.packet_id != CSpawnEntity::to_id(CURRENT_MC_VERSION)
                || self.id.load(Ordering::Relaxed) != -1
            {
                return;
            }
            let world = event.player.world();
            if let Ok(id) = event.payload.as_ref().get_var_int()
                && let Some(tracked) = world.entity_tracker.get_tracked_entity(id.0)
                && tracked.entity.get_entity().entity_type == &EntityType::OAK_BOAT
            {
                self.id.store(id.0, Ordering::Relaxed);
                assert!(self.dispenser.get_stack(0).is_empty());
                self.dispenser.set_stack(
                    0,
                    pumpkin_data::item_stack::ItemStack::new(1, &pumpkin_data::item::Item::STICK),
                );
                if self.remove {
                    world.remove_entity(tracked.entity.as_ref());
                } else {
                    let held = event.player.inventory().held_item();
                    server.item_registry.on_use_with_rotation(
                        &held,
                        &event.player,
                        0.0,
                        45.0,
                        Hand::Right,
                    );
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispensed_boat_is_live_during_its_spawn_packet_observer() -> TestResult {
    assert_dispensed_boat_registration(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispensed_boat_removed_from_its_spawn_observer_is_not_reregistered() -> TestResult {
    assert_dispensed_boat_registration(true).await
}

async fn assert_dispensed_boat_registration(remove: bool) -> TestResult {
    use crate::block::{
        BlockBehaviour, OnScheduledTickArgs, blocks::redstone::dispenser::DispenserBlock,
        entities::dispenser::DispenserBlockEntity,
    };
    use pumpkin_data::{
        block_properties::{DispenserLikeProperties, Facing},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::inventory::Inventory;
    use pumpkin_util::{Hand, math::position::BlockPos};
    use std::sync::atomic::AtomicI32;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let chunk = boat_placement_platform(&world);
    let position = BlockPos::new(8, 65, 9);
    let mut props = DispenserLikeProperties::default(&Block::DISPENSER);
    props.facing = Facing::North;
    chunk.set_block_absolute_y(8, 65, 9, props.to_state_id(&Block::DISPENSER));
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    chunk.set_block_absolute_y(9, 65, 8, Block::WATER.default_state.id);
    let dispenser = Arc::new(DispenserBlockEntity::new(position));
    world.add_block_entity(dispenser.clone());
    let item = ItemStack::new(1, &Item::OAK_BOAT);
    player.inventory().set_held_item(item.clone());
    player
        .get_entity()
        .set_pos(BOAT_PLACEMENT_OFFSET.add_raw(0.2, 1.0, 0.0));
    mark_origin_chunk_sent(&player);
    let observer = Arc::new(ObserveDispense {
        remove,
        id: AtomicI32::new(-1),
        dispenser: dispenser.clone(),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    let dispense = || {
        dispenser.set_stack(0, item.copy_with_count(1));
        DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
            state_id: world.get_block_state_id(&position),
            world: &world,
            block: &Block::DISPENSER,
            position: &position,
        });
    };
    let place = || {
        server
            .item_registry
            .on_use_with_rotation(&item, &player, 0.0, 45.0, Hand::Right);
    };
    dispense();
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    let id = observer.id.load(Ordering::Relaxed);
    assert_ne!(id, -1);
    assert_eq!(dispenser.get_stack(0).item, &Item::STICK);
    if remove {
        assert!(world.get_entity_by_id(id).is_none());
        assert!(!world.entity_tracker.has_entity_with_id(id));
        dispense();
        assert_eq!(boat_placement_actors(&world).len(), 1);
    } else {
        let first = world.get_entity_by_id(id).ok_or("Missing dispensed hull")?;
        assert_eq!(first.get_entity().pos.load(), Vector3::new(8.5, 65.5, 8.25));
        let bounds = first.get_entity().bounding_box.load();
        assert_eq!(boat_placement_actors(&world).len(), 1);
        assert_eq!(player.inventory().held_item().uid, item.uid);
        place();
        assert_eq!(boat_placement_actors(&world).len(), 1);
        assert_eq!(player.inventory().held_item().uid, item.uid);
        world.remove_entity(first.as_ref());
        place();
        let boats = boat_placement_actors(&world);
        assert_eq!(boats.len(), 1);
        assert!(bounds.intersects(&boats[0].get_entity().bounding_box.load()));
        assert!(player.inventory().held_item().is_empty());
        dispense();
        assert_eq!(boat_placement_actors(&world).len(), 2);
        assert!(dispenser.get_stack(0).is_empty());
    }
    world.level.shutdown().await;
    Ok(())
}

struct ObserveDispenserEffects {
    position: pumpkin_util::math::position::BlockPos,
    effects: Mutex<Vec<(i32, i32)>>,
    excluded_player: i32,
    excluded_packets: std::sync::atomic::AtomicUsize,
    leave_range_after_sound: AtomicBool,
    world_after_sound: Mutex<Option<Arc<World>>>,
}
impl EventRwHandler<PacketSentEvent> for ObserveDispenserEffects {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::java::client::play::CWorldEvent;

        Box::pin(async move {
            let mut payload = event.payload.as_ref();
            if event.packet_id == CWorldEvent::to_id(CURRENT_MC_VERSION)
                && let Ok(code) = payload.get_i32_be()
                && payload
                    .get_block_pos(&CURRENT_MC_VERSION)
                    .is_ok_and(|pos| pos == self.position)
                && let Ok(data) = payload.get_i32_be()
            {
                if event.player.entity_id() == self.excluded_player {
                    self.excluded_packets.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.effects
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((code, data));
                    if code == 1000 {
                        if let Some(destination) = self
                            .world_after_sound
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .take()
                        {
                            event.player.get_entity().world.store(destination);
                        } else if self.leave_range_after_sound.load(Ordering::Relaxed) {
                            event
                                .player
                                .get_entity()
                                .set_pos(Vector3::new(73.0, 65.0, 9.0));
                        }
                    }
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "One fixture compares dispense effects across both client protocols."
)]
async fn dispensed_boat_preserves_stack_pitch_and_plays_java_effects() -> TestResult {
    use crate::block::{
        BlockBehaviour, OnScheduledTickArgs, blocks::redstone::dispenser::DispenserBlock,
        entities::dispenser::DispenserBlockEntity,
    };
    use pumpkin_data::{
        block_properties::{DispenserLikeProperties, Facing},
        data_component_impl::EntityDataImpl,
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::inventory::Inventory;
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_protocol::{
        bedrock::client::level_event::CLevelEvent, codec::var_int::VarInt, packet::Packet,
        serial::PacketRead,
    };
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (watcher, _peer) = java_equipment_watcher(&server, &world)?;
    mark_origin_chunk_sent(&watcher);
    let chunk = boat_placement_platform(&world);
    let position = BlockPos::new(8, 65, 9);
    watcher
        .get_entity()
        .set_pos(Vector3::new(-55.75, 65.0, 9.0));
    let (far_watcher, _far_peer) = java_rider(&server, &world, "deadmau5")?;
    let far_client = far_watcher.client.java().ok_or("Java watcher")?;
    far_client.player.store(Arc::new(Some(far_watcher.clone())));
    far_watcher
        .get_entity()
        .set_pos(Vector3::new(72.0, 65.0, 9.0));
    let (bedrock, mut bedrock_packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let dispenser = Arc::new(DispenserBlockEntity::new(position));
    world.add_block_entity(dispenser.clone());
    let observer = Arc::new(ObserveDispenserEffects {
        position,
        effects: Mutex::new(Vec::new()),
        excluded_player: far_watcher.entity_id(),
        excluded_packets: std::sync::atomic::AtomicUsize::new(0),
        leave_range_after_sound: AtomicBool::new(false),
        world_after_sound: Mutex::new(None),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    let mut rotation = NbtCompound::new();
    rotation.put_list("Rotation", vec![NbtTag::Float(70.0), NbtTag::Float(27.0)]);
    let mut stack = ItemStack::new(1, &Item::OAK_BOAT);
    stack.set_data_component(EntityDataImpl {
        entity_type: Some(&EntityType::OAK_BOAT),
        nbt: Some(rotation),
    });

    let dispense = async |facing| -> Result<Vec<(i32, i32)>, Box<dyn std::error::Error>> {
        observer
            .effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let mut props = DispenserLikeProperties::default(&Block::DISPENSER);
        props.facing = facing;
        chunk.set_block_absolute_y(8, 65, 9, props.to_state_id(&Block::DISPENSER));
        dispenser.set_stack(0, stack.copy_with_count(1));
        DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
            state_id: world.get_block_state_id(&position),
            world: &world,
            block: &Block::DISPENSER,
            position: &position,
        });
        assert!(dispenser.get_stack(0).is_empty());
        java_writer_fence(watcher.client.java().ok_or("Java watcher")?).await?;
        java_writer_fence(far_client).await?;
        Ok(observer
            .effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    };

    chunk.set_block_absolute_y(9, 64, 9, Block::WATER.default_state.id);
    chunk.set_block_absolute_y(8, 64, 9, Block::WATER.default_state.id);
    for (facing, event_data) in [(Facing::East, 5), (Facing::Down, 0)] {
        let effects = dispense(facing).await?;
        assert_eq!(observer.excluded_packets.load(Ordering::Relaxed), 0);
        assert_eq!(effects, [(2000, event_data), (1000, 0)]);
        let boats = boat_placement_actors(&world);
        assert_eq!(boats.len(), 1);
        let hull = boats[0].get_entity();
        assert_eq!((hull.yaw.load(), hull.pitch.load()), (270.0, 27.0));
        world.remove_entity(boats[0].as_ref());
    }
    assert_eq!(dispense(Facing::North).await?, [(2000, 2), (1000, 0)]);
    assert!(boat_placement_actors(&world).is_empty());
    assert_eq!(
        world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity
                .cast_any()
                .downcast_ref::<crate::entity::item::ItemEntity>())
            .map(crate::entity::item::ItemEntity::get_pickup_delay)
            .collect::<Vec<_>>(),
        [0]
    );
    assert_eq!(observer.excluded_packets.load(Ordering::Relaxed), 0);
    let mut bedrock_effects = Vec::new();
    while let Ok(packet) = bedrock_packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CLevelEvent::PACKET_ID
        {
            let mut input = payload.as_ref();
            let code = VarInt::read(&mut input)?.0;
            let _position = Vector3::<f32>::read(&mut input)?;
            let data = VarInt::read(&mut input)?.0;
            bedrock_effects.push((code, data));
        }
    }
    assert_eq!(
        bedrock_effects,
        [
            (2000, 5),
            (1000, 0),
            (2000, 4),
            (1000, 0),
            (2000, 1),
            (1000, 0)
        ]
    );
    observer
        .leave_range_after_sound
        .store(true, Ordering::Relaxed);
    assert_eq!(dispense(Facing::East).await?, [(2000, 5), (1000, 0)]);
    assert!(dispense(Facing::East).await?.is_empty());
    assert_eq!(
        watcher.get_entity().pos.load(),
        Vector3::new(73.0, 65.0, 9.0)
    );
    let destination_dir = tempfile::tempdir()?;
    let (_destination_server, destination) = vehicle_world(&destination_dir).await?;
    observer
        .leave_range_after_sound
        .store(false, Ordering::Relaxed);
    *observer
        .world_after_sound
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(destination.clone());
    let in_range = Vector3::new(8.5, 65.0, 9.5);
    watcher.get_entity().set_pos(in_range);
    assert_eq!(dispense(Facing::East).await?, [(2000, 5), (1000, 0)]);
    assert!(dispense(Facing::East).await?.is_empty());
    assert_eq!(watcher.get_entity().pos.load(), in_range);
    assert!(Arc::ptr_eq(
        &destination,
        &watcher.get_entity().world.load()
    ));
    watcher.get_entity().world.store(world.clone());
    destination.level.shutdown().await;
    let bedrock_client = bedrock.client.bedrock().ok_or("Bedrock watcher")?;
    bedrock_client.clear_player();
    bedrock_client.close().await;
    far_client.close();
    far_client.player.store(Arc::new(None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispensed_boat_removed_during_dry_ejection_stays_removed() -> TestResult {
    use crate::block::{
        BlockBehaviour, OnScheduledTickArgs, blocks::redstone::dispenser::DispenserBlock,
        entities::dispenser::DispenserBlockEntity,
    };
    use pumpkin_data::{
        block_properties::{DispenserLikeProperties, Facing},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::inventory::Inventory;
    use pumpkin_protocol::java::client::play::CSpawnEntity;
    use pumpkin_util::math::position::BlockPos;
    use std::sync::atomic::AtomicI32;

    struct RemoveEjection(AtomicI32);
    impl EventRwHandler<PacketSentEvent> for RemoveEjection {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = event.player.world();
                if event.packet_id == CSpawnEntity::to_id(CURRENT_MC_VERSION)
                    && let Ok(id) = event.payload.as_ref().get_var_int()
                    && let Some(tracked) = world.entity_tracker.get_tracked_entity(id.0)
                    && tracked.entity.get_entity().entity_type == &EntityType::ITEM
                {
                    world.remove_entity(tracked.entity.as_ref());
                    self.0.store(id.0, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (watcher, _peer) = java_equipment_watcher(&server, &world)?;
    mark_origin_chunk_sent(&watcher);
    let chunk = boat_placement_platform(&world);
    let position = BlockPos::new(8, 65, 9);
    let mut properties = DispenserLikeProperties::default(&Block::DISPENSER);
    properties.facing = Facing::North;
    chunk.set_block_absolute_y(8, 65, 9, properties.to_state_id(&Block::DISPENSER));
    let dispenser = Arc::new(DispenserBlockEntity::new(position));
    dispenser.set_stack(0, ItemStack::new(1, &Item::OAK_BOAT));
    world.add_block_entity(dispenser.clone());

    let observer = Arc::new(RemoveEjection(AtomicI32::new(-1)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
        state_id: world.get_block_state_id(&position),
        world: &world,
        block: &Block::DISPENSER,
        position: &position,
    });

    java_writer_fence(watcher.client.java().ok_or("Java watcher")?).await?;
    let id = observer.0.load(Ordering::Relaxed);
    assert_ne!(id, -1);
    assert!(dispenser.get_stack(0).is_empty());
    assert!(world.get_entity_by_id(id).is_none());
    assert!(!world.entity_tracker.has_entity_with_id(id));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispensed_boat_rejects_equal_stack_replaced_by_spawn_observer() -> TestResult {
    assert_dispensed_boat_rejects_replaced_source(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispensed_boat_rejects_dispenser_replaced_by_spawn_observer() -> TestResult {
    assert_dispensed_boat_rejects_replaced_source(true).await
}

async fn assert_dispensed_boat_rejects_replaced_source(replace_dispenser: bool) -> TestResult {
    use crate::{
        block::{
            BlockBehaviour, OnScheduledTickArgs, blocks::redstone::dispenser::DispenserBlock,
            entities::dispenser::DispenserBlockEntity,
        },
        plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
    };
    use pumpkin_data::{
        block_properties::{DispenserLikeProperties, Facing},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::inventory::Inventory;
    use pumpkin_util::math::position::BlockPos;

    struct ReplaceSource {
        world: Arc<World>,
        original: Arc<DispenserBlockEntity>,
        replacement: Arc<DispenserBlockEntity>,
        stack: ItemStack,
    }
    impl EventRwHandler<EntitySpawnEvent> for ReplaceSource {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.replacement.set_stack(0, self.stack.clone());
                if !Arc::ptr_eq(&self.original, &self.replacement) {
                    self.world.add_block_entity(self.replacement.clone());
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let position = BlockPos::new(8, 65, 9);
    let mut props = DispenserLikeProperties::default(&Block::DISPENSER);
    props.facing = Facing::North;
    chunk.set_block_absolute_y(8, 65, 9, props.to_state_id(&Block::DISPENSER));
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    let dispenser = Arc::new(DispenserBlockEntity::new(position));
    world.add_block_entity(dispenser.clone());
    let stack = ItemStack::new(1, &Item::OAK_BOAT);
    let replacement = stack.copy_with_count(1);
    assert_ne!(replacement.uid, stack.uid);
    let original_uid = stack.uid;
    dispenser.set_stack(0, stack);
    let current = if replace_dispenser {
        Arc::new(DispenserBlockEntity::new(position))
    } else {
        dispenser.clone()
    };
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(
            Arc::new(ReplaceSource {
                world: world.clone(),
                original: dispenser.clone(),
                replacement: current.clone(),
                stack: replacement.clone(),
            }),
            EventPriority::Normal,
            None,
        );
    DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
        state_id: world.get_block_state_id(&position),
        world: &world,
        block: &Block::DISPENSER,
        position: &position,
    });
    assert!(boat_placement_actors(&world).is_empty());
    assert_eq!(current.get_stack(0).uid, replacement.uid);
    assert_eq!(current.get_stack(0).item_count, 1);
    if replace_dispenser {
        assert_eq!(dispenser.get_stack(0).uid, original_uid);
        assert_eq!(dispenser.get_stack(0).item_count, 1);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_boat_placements_commit_only_one_overlapping_hull() -> TestResult {
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_util::Hand;
    use std::sync::atomic::AtomicUsize;

    struct WaitForBothPlacements(tokio::sync::Barrier, AtomicUsize);
    impl EventRwHandler<EntitySpawnEvent> for WaitForBothPlacements {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::OAK_BOAT.id.to_string() {
                    self.1.fetch_add(1, Ordering::Relaxed);
                    assert!(
                        tokio::time::timeout(std::time::Duration::from_secs(5), self.0.wait())
                            .await
                            .is_ok(),
                        "Both placement attempts should reach the spawn event"
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (first, _first_peer) = java_rider(&server, &world, "Notch")?;
    let (second, _second_peer) = java_rider(&server, &world, "jeb_")?;
    boat_placement_platform(&world);
    first.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    second
        .get_entity()
        .set_pos(BOAT_PLACEMENT_OFFSET.add_raw(-0.75, 0.0, 0.0));
    let barrier = Arc::new(WaitForBothPlacements(
        tokio::sync::Barrier::new(2),
        AtomicUsize::new(0),
    ));
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(barrier.clone(), EventPriority::Normal, None);
    let place = |player: Arc<crate::entity::player::Player>| {
        let stack = ItemStack::new(1, &Item::OAK_BOAT);
        player.inventory().set_held_item(stack.clone());
        let server = server.clone();
        tokio::task::spawn_blocking(move || {
            server
                .item_registry
                .on_use_with_rotation(&stack, &player, 0.0, 45.0, Hand::Right);
        })
    };
    let first_request = place(first.clone());
    let second_request = place(second.clone());
    first_request.await?;
    second_request.await?;
    assert_eq!(barrier.1.load(Ordering::Relaxed), 2);

    assert_eq!(boat_placement_actors(&world).len(), 1);
    let mut outcomes = [first, second].map(|player| {
        (
            player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
            player.inventory().held_item().item_count,
        )
    });
    outcomes.sort_unstable();
    assert_eq!(outcomes, [(0, 1), (1, 0)]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_placement_uses_the_selected_hotbar_slot() -> TestResult {
    use crate::plugin::api::events::player::item_held::PlayerItemHeldEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use std::sync::atomic::AtomicUsize;

    struct KeepSelected;
    impl EventRwHandler<PlayerItemHeldEvent> for KeepSelected {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerItemHeldEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move { event.cancelled = true })
        }
    }
    struct MoveOnUse {
        enabled: AtomicBool,
        calls: AtomicUsize,
    }
    impl EventRwHandler<PlayerInteractEvent> for MoveOnUse {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::Relaxed);
                if self.enabled.swap(false, Ordering::Relaxed) {
                    let inventory = event.player.inventory();
                    let same_boat = inventory.held_item();
                    inventory.set_slot(0, ItemStack::EMPTY.clone());
                    inventory.set_slot(2, same_boat);
                    inventory.set_selected_slot(2);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (player, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    player.get_entity().set_rotation(0.0, 45.0);
    let boat = ItemStack::new(1, &Item::OAK_BOAT);
    player.inventory().set_slot(0, boat.clone());
    let other = boat.copy_with_count(1);
    player.inventory().set_slot(1, other.clone());
    server
        .plugin_manager
        .register_blocking::<PlayerItemHeldEvent, _>(
            Arc::new(KeepSelected),
            EventPriority::Normal,
            None,
        );
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    client.select_hotbar_slot(&server, &player, 1, 0);
    assert_eq!(player.inventory().get_selected_slot(), 0);
    let observer = Arc::new(MoveOnUse {
        enabled: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(observer.clone(), EventPriority::Normal, None);

    bedrock_boat_click(&player, 1, &other)?;
    assert_eq!(observer.calls.load(Ordering::Relaxed), 0);
    assert!(boat_placement_actors(&world).is_empty());
    assert_eq!(player.inventory().get_slot(0).uid, boat.uid);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
        0
    );
    observer.enabled.store(true, Ordering::Relaxed);
    bedrock_boat_click(&player, 0, &boat)?;
    assert_eq!(observer.calls.load(Ordering::Relaxed), 1);
    assert_eq!(player.inventory().get_selected_slot(), 2);
    assert_eq!(player.inventory().held_item().uid, boat.uid);
    assert!(boat_placement_actors(&world).is_empty());

    let mut packet = bedrock_use_item_transaction(2, &boat, 1);
    packet.legacy_request_id = pumpkin_protocol::codec::var_int::VarInt(-5);
    client.handle_inventory_action(&player, packet, &mut crate::world::PacketRegions::default());
    assert_eq!(bedrock_boat_legacy_responses(&mut packets)?, [(-5, 0)]);
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(player.inventory().get_slot(1).uid, other.uid);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
        1
    );
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_placement_rejects_a_different_boat_in_the_same_slot() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (player, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    player.get_entity().set_rotation(0.0, 45.0);
    let old = ItemStack::new(1, &Item::OAK_BOAT);
    let chest_boat = ItemStack::new(1, &Item::OAK_CHEST_BOAT);
    player.inventory().set_held_item(old.clone());
    player.inventory().set_held_item(chest_boat.clone());
    let placed = || {
        world
            .entities
            .load()
            .iter()
            .filter(|entity| {
                let kind = entity.get_entity().entity_type;
                kind == &EntityType::OAK_CHEST_BOAT || kind == &EntityType::OAK_BOAT
            })
            .count()
    };
    bedrock_boat_click(&player, 0, &old)?;
    assert_eq!(placed(), 0);
    assert_eq!(player.inventory().held_item().uid, chest_boat.uid);
    bedrock_boat_interaction(&player, 0, &old, 0)?;
    assert_eq!(placed(), 0);
    assert_eq!(player.inventory().held_item().item, &Item::OAK_CHEST_BOAT);
    assert_eq!(player.inventory().held_item().uid, chest_boat.uid);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
        0
    );
    bedrock_boat_interaction(&player, 0, &chest_boat, 0)?;
    assert_eq!(placed(), 1);
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_CHEST_BOAT.id)),
        1
    );
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_block_click_debits_the_original_slot() -> TestResult {
    use crate::{
        block::entities::decorated_pot::DecoratedPotBlockEntity,
        plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent,
    };
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_protocol::bedrock::{
        network_item::NetworkItemDescriptor, server::inventory_transaction::InventoryAction,
    };
    use pumpkin_util::math::position::BlockPos;

    struct MoveOriginalAndSelectOtherSlot;
    impl EventRwHandler<PlayerStatisticIncrementEvent> for MoveOriginalAndSelectOtherSlot {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let inventory = event.player.inventory();
                let original = inventory.get_slot(1);
                inventory.set_slot(1, ItemStack::EMPTY.clone());
                inventory.set_slot(PlayerInventory::OFF_HAND_SLOT, original);
                inventory.set_selected_slot(0);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    chunk.set_block_absolute_y(8, 63, 8, Block::DECORATED_POT.default_state.id);
    let pot = Arc::new(DecoratedPotBlockEntity::new(BlockPos::new(8, 63, 8)));
    world.add_block_entity(pot.clone());
    let (player, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let first = ItemStack::new(1, &Item::OAK_BOAT);
    let second = first.copy_with_count(1);
    let inventory = player.inventory();
    inventory.set_slot(0, first.clone());
    inventory.set_slot(1, second.clone());
    inventory.set_selected_slot(1);

    let client = player.client.bedrock().ok_or("Bedrock player")?;
    let predicted_deposit = |slot, stack: &ItemStack, request| {
        let mut packet = bedrock_use_item_transaction(slot, stack, 0);
        packet.legacy_request_id = pumpkin_protocol::codec::var_int::VarInt(request);
        packet.actions.push(InventoryAction {
            source_type: 0,
            window_id: Some(0),
            source_flags: None,
            inventory_slot: u32::try_from(slot)?,
            old_item: NetworkItemDescriptor::from(stack),
            new_item: NetworkItemDescriptor::from(ItemStack::EMPTY),
        });
        client.handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    predicted_deposit(0, &first, -1)?;
    assert!(pot.get_item().is_none_or(|stack| stack.is_empty()));
    assert_eq!(inventory.get_slot(0).uid, first.uid);
    assert_eq!(inventory.get_slot(1).uid, second.uid);
    assert!(boat_placement_actors(&world).is_empty());

    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            Arc::new(MoveOriginalAndSelectOtherSlot),
            EventPriority::Normal,
            None,
        );
    predicted_deposit(1, &second, -3)?;
    assert_eq!(inventory.get_selected_slot(), 0);
    assert_eq!(inventory.get_slot(0).uid, first.uid);
    assert!(inventory.get_slot(1).is_empty());
    assert!(
        inventory
            .get_slot(PlayerInventory::OFF_HAND_SLOT)
            .is_empty()
    );
    let contained = pot.get_item().ok_or("The pot should contain the boat")?;
    assert_eq!(contained.item, &Item::OAK_BOAT);
    assert_eq!(contained.item_count, 1);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
        1,
    );
    assert_eq!(
        bedrock_boat_legacy_responses(&mut packets)?,
        [(-1, 1), (-3, 0)]
    );
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_same_slot_shield_replacement_restarts_use() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_sneaking(true);
    for _ in 0..2 {
        let shield = ItemStack::new(1, &Item::SHIELD);
        player.inventory().set_held_item(shield.clone());
        player.update_bedrock_shield_sneaking();
        assert_eq!(
            player
                .living_entity
                .item_in_use
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .uid,
            shield.uid
        );
    }
    player.get_entity().set_sneaking(false);
    player.update_bedrock_shield_sneaking();
    assert!(player.living_entity.item_in_use.lock().unwrap().is_none());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_offhand_brush_uses_the_selected_hand() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_protocol::bedrock::server::inventory_transaction::{HandSlot, TransactionData};
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let _chunk = boat_placement_platform(&world);
    let (player, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 8.5));
    player.get_entity().set_rotation(0.0, 90.0);
    for main in [&Item::OAK_BOAT, &Item::STICK] {
        player.inventory().set_held_item(ItemStack::new(1, main));
        let brush = ItemStack::new(1, &Item::BRUSH);
        player
            .inventory()
            .set_slot(PlayerInventory::OFF_HAND_SLOT, brush.clone());
        let mut packet = bedrock_use_item_transaction(0, &brush, 0);
        if let TransactionData::UseItem(data) = &mut packet.transaction_data {
            data.hand = HandSlot::Offhand;
        }
        player.client.bedrock().unwrap().handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
        assert_eq!(
            *player.living_entity.active_hand.lock().unwrap(),
            Some(pumpkin_util::Hand::Left)
        );
        player.living_entity.clear_active_hand();
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "The lever, item and pot share one addressed offhand."
)]
async fn bedrock_boat_in_main_hand_preserves_offhand_block_and_item_actions() -> TestResult {
    use crate::{
        block::entities::decorated_pot::DecoratedPotBlockEntity,
        plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent,
    };
    use pumpkin_data::{block_properties::LeverLikeProperties, item::Item, item_stack::ItemStack};
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_protocol::bedrock::server::inventory_transaction::{HandSlot, TransactionData};

    struct MoveOffhandAtInsertion;
    impl EventRwHandler<PlayerStatisticIncrementEvent> for MoveOffhandAtInsertion {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let inventory = event.player.inventory();
                let offhand = inventory.get_slot(PlayerInventory::OFF_HAND_SLOT);
                inventory.set_slot(PlayerInventory::OFF_HAND_SLOT, ItemStack::EMPTY.clone());
                inventory.set_slot(2, offhand);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    chunk.set_block_absolute_y(8, 63, 8, Block::LEVER.default_state.id);
    let (player, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let boat = ItemStack::new(1, &Item::OAK_BOAT);
    player.inventory().set_held_item(boat.clone());

    let mut packet = bedrock_use_item_transaction(0, ItemStack::EMPTY, 0);
    let TransactionData::UseItem(data) = &mut packet.transaction_data else {
        return Err("Expected an item-use transaction".into());
    };
    data.hand = HandSlot::Offhand;
    let position = data.block_position;
    let powered =
        || LeverLikeProperties::from_state_id(world.get_block_state_id(&position)).powered;
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    assert!(!powered());
    client.handle_inventory_action(&player, packet, &mut crate::world::PacketRegions::default());
    assert!(powered());
    assert_eq!(player.inventory().held_item().uid, boat.uid);

    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    let rocket = ItemStack::new(1, &Item::FIREWORK_ROCKET);
    player
        .inventory()
        .set_slot(PlayerInventory::OFF_HAND_SLOT, rocket.clone());
    let mut packet = bedrock_use_item_transaction(0, &rocket, 0);
    if let TransactionData::UseItem(data) = &mut packet.transaction_data {
        data.hand = HandSlot::Offhand;
    }
    client.handle_inventory_action(&player, packet, &mut crate::world::PacketRegions::default());
    assert_eq!(player.inventory().held_item().uid, boat.uid);
    assert!(
        player
            .inventory()
            .get_slot(PlayerInventory::OFF_HAND_SLOT)
            .is_empty()
    );
    assert_eq!(
        world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.get_entity().entity_type == &EntityType::FIREWORK_ROCKET)
            .count(),
        1
    );
    chunk.set_block_absolute_y(8, 63, 8, Block::DECORATED_POT.default_state.id);
    let pot = Arc::new(DecoratedPotBlockEntity::new(position));
    world.add_block_entity(pot.clone());
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            Arc::new(MoveOffhandAtInsertion),
            EventPriority::Normal,
            None,
        );
    player
        .inventory()
        .set_slot(PlayerInventory::OFF_HAND_SLOT, rocket.clone());
    let mut deposit = bedrock_use_item_transaction(0, &rocket, 0);
    if let TransactionData::UseItem(data) = &mut deposit.transaction_data {
        data.hand = HandSlot::Offhand;
        data.item_in_hand_network_id = Some(rocket.uid);
    }
    client.handle_inventory_action(
        &player,
        deposit,
        &mut crate::world::PacketRegions::default(),
    );
    assert_eq!(player.inventory().held_item().uid, boat.uid);
    assert!(player.inventory().get_slot(2).is_empty());
    assert!(
        player
            .inventory()
            .get_slot(PlayerInventory::OFF_HAND_SLOT)
            .is_empty()
    );
    assert!(
        pot.get_item().is_some_and(
            |stack| stack.get_item() == &Item::FIREWORK_ROCKET && stack.item_count == 1
        )
    );
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_pot_transfer_rejects_a_retiring_or_detached_pot() -> TestResult {
    use crate::{
        block::entities::decorated_pot::DecoratedPotBlockEntity, entity::player::Player,
        plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
    };
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_world::world::BlockFlags;

    fn transfer(world: &World, pot: &DecoratedPotBlockEntity, player: &Player) -> bool {
        let source = player.inventory().get_slot(0);
        let mut awarded = source.copy_with_count(1);
        pot.try_insert_item_from_slot(world, &mut awarded, 1, || {
            player
                .inventory()
                .replace_slot_if_same(0, &source, ItemStack::EMPTY.clone())
        })
        .is_some()
    }

    struct TransferDuringScatter {
        pot: Arc<DecoratedPotBlockEntity>,
        chunk: Arc<ChunkData>,
        player: Arc<Player>,
        called: AtomicBool,
    }

    impl EventRwHandler<EntitySpawnEvent> for TransferDuringScatter {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::ITEM.id.to_string() {
                    self.called.store(true, Ordering::Relaxed);

                    let mapped = event.world.get_block_entity(&self.pot.position);
                    assert!(mapped.is_none());
                    assert!(self.pot.get_item().is_none());
                    // A second block write can restore the state while the detached pot is still scattering.
                    let state = Block::DECORATED_POT.default_state.id;
                    self.chunk.set_block_absolute_y(8, 63, 8, state);
                    assert!(!transfer(&event.world, &self.pot, &self.player));
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let position = BlockPos::new(8, 63, 8);
    chunk.set_block_absolute_y(8, 63, 8, Block::DECORATED_POT.default_state.id);
    let pot = Arc::new(DecoratedPotBlockEntity::new(position));
    pot.set_stack(0, ItemStack::new(1, &Item::STICK));
    world.add_block_entity(pot.clone());
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let boat = ItemStack::new(1, &Item::OAK_BOAT);
    player.inventory().set_held_item(boat.clone());
    let observer = Arc::new(TransferDuringScatter {
        pot: pot.clone(),
        chunk,
        player: player.clone(),
        called: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(observer.clone(), EventPriority::Normal, None);
    world.set_block_state(
        &position,
        Block::AIR.default_state.id,
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    assert!(observer.called.load(Ordering::Relaxed));
    assert!(pot.get_item().is_none());
    assert_eq!(player.inventory().held_item().uid, boat.uid);

    let detached = Arc::new(DecoratedPotBlockEntity::new(position));
    world.add_block_entity(detached.clone());
    let replacement = Arc::new(DecoratedPotBlockEntity::new(position));
    world.add_block_entity(replacement.clone());
    assert!(!transfer(&world, &detached, &player));
    assert_eq!(player.inventory().held_item().uid, boat.uid);
    assert!(detached.get_item().is_none());
    assert!(replacement.get_item().is_none());
    assert!(transfer(&world, &replacement, &player));
    assert!(player.inventory().held_item().is_empty());
    assert!(
        replacement
            .get_item()
            .is_some_and(|item| item.item == &Item::OAK_BOAT && item.item_count == 1)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_hand_pot_use_only_queues_the_negative_wobble() -> TestResult {
    use crate::{
        block::entities::decorated_pot::DecoratedPotBlockEntity,
        entity::player::simulated_player::SimulatedPlayer,
    };
    use pumpkin_util::{Hand, math::position::BlockPos};

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let pos = BlockPos::new(8, 63, 8);
    chunk.set_block_absolute_y(8, 63, 8, Block::DECORATED_POT.default_state.id);
    let pot = Arc::new(DecoratedPotBlockEntity::new(pos));
    world.add_block_entity(pot.clone());
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    SimulatedPlayer::new(player, Arc::downgrade(&server)).use_block_face(
        &pos,
        pumpkin_data::BlockDirection::Up,
        Hand::Right,
    )?;
    assert!(pot.get_item().is_none_or(|item| item.is_empty()));
    let event = {
        let mut events = world
            .synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let event = events.pop_front().ok_or("missing pot wobble")?;
        assert!(events.pop_front().is_none(), "expected a single wobble");
        event
    };
    assert_eq!(
        (event.pos, event.block, event.r#type, event.data),
        (pos, Block::DECORATED_POT.id, 1, 1)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_campfire_debits_before_statistics_and_rejects_stale_food() -> TestResult {
    use crate::{
        block::entities::campfire::CampfireBlockEntity,
        plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent,
    };
    use pumpkin_data::{
        block_properties::CampfireLikeProperties, item::Item, item_stack::ItemStack,
    };
    use pumpkin_protocol::bedrock::server::inventory_transaction::TransactionData;
    use pumpkin_util::math::position::BlockPos;
    struct ReplaceFood(std::sync::atomic::AtomicU8);
    impl EventRwHandler<PlayerStatisticIncrementEvent> for ReplaceFood {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            let inventory = event.player.inventory();
            let held = inventory.held_item();
            self.0.store(held.item_count, Ordering::Relaxed);
            inventory.set_held_item(held.copy_with_count(held.item_count));
            Box::pin(std::future::ready(()))
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let pos = BlockPos::new(8, 63, 8);
    chunk.set_block_absolute_y(8, 63, 8, Block::CAMPFIRE.default_state.id);
    let campfire = Arc::new(CampfireBlockEntity::new(pos));
    world.add_block_entity(campfire.clone());
    let (player, _packets) = bedrock_rider(&server, &world, "Chef").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let observer = Arc::new(ReplaceFood(0.into()));
    server
        .plugin_manager
        .register_blocking(observer.clone(), EventPriority::Normal, None);
    let use_stack = |stack: &ItemStack| {
        let mut packet = bedrock_use_item_transaction(0, stack, 0);
        if let TransactionData::UseItem(data) = &mut packet.transaction_data {
            data.client_prediction = 1;
            data.item_in_hand_network_id = Some(stack.uid);
        }
        client.handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
    };
    let food = ItemStack::new(2, &Item::BEEF);
    player.inventory().set_held_item(food.clone());
    use_stack(&food);
    assert_eq!(campfire.items[0].lock().unwrap().item, &Item::BEEF);
    assert_eq!(observer.0.load(Ordering::Relaxed), 1);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_ne!(player.inventory().held_item().uid, food.uid);
    use_stack(&food);
    assert!(campfire.items[1].lock().unwrap().is_empty());
    let shovel = ItemStack::new(1, &Item::IRON_SHOVEL);
    player.inventory().set_held_item(shovel.clone());
    use_stack(&shovel);
    assert!(!CampfireLikeProperties::from_state_id(world.get_block_state_id(&pos)).lit);
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_pot_uses_the_live_hand_and_leaves_canonical_air() -> TestResult {
    use crate::block::entities::decorated_pot::DecoratedPotBlockEntity;
    use pumpkin_data::{block_properties::LeverLikeProperties, item::Item, item_stack::ItemStack};
    use pumpkin_protocol::bedrock::server::inventory_transaction::TransactionData;
    use pumpkin_util::math::position::BlockPos;

    struct VetoPot(AtomicBool);
    impl EventRwHandler<PlayerInteractEvent> for VetoPot {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let pot_pos = BlockPos::new(8, 63, 8);
    let lever = BlockPos::new(9, 63, 8);
    chunk.set_block_absolute_y(8, 63, 8, Block::DECORATED_POT.default_state.id);
    chunk.set_block_absolute_y(9, 63, 8, Block::LEVER.default_state.id);
    let pot = Arc::new(DecoratedPotBlockEntity::new(pot_pos));
    world.add_block_entity(pot.clone());
    let (player, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let earlier = ItemStack::new(1, &Item::OAK_BOAT);
    let current = earlier.copy_with_count(1);
    player.inventory().set_held_item(current.clone());
    let veto = Arc::new(VetoPot(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(veto.clone(), EventPriority::Normal, None);

    let deposit = |id| {
        let mut packet = bedrock_use_item_transaction(0, &current, 0);
        if let TransactionData::UseItem(data) = &mut packet.transaction_data {
            data.item_in_hand_network_id = Some(id);
        }
        client.handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
    };
    deposit(earlier.uid);
    assert!(pot.get_item().is_none_or(|item| item.is_empty()));
    veto.0.store(true, Ordering::Relaxed);
    deposit(current.uid);
    assert!(pot.get_item().is_none_or(|item| item.is_empty()));
    veto.0.store(false, Ordering::Relaxed);
    player
        .get_entity()
        .set_pos(BOAT_PLACEMENT_OFFSET.add_raw(20.0, 0.0, 0.0));
    deposit(current.uid);
    assert!(pot.get_item().is_none_or(|item| item.is_empty()));
    assert_eq!(player.inventory().held_item().uid, current.uid);

    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    deposit(current.uid);
    assert!(
        pot.get_item()
            .is_some_and(|item| item.get_item() == &Item::OAK_BOAT)
    );
    assert_eq!(player.inventory().held_item().item, &Item::AIR);
    let mut packet = bedrock_use_item_transaction(0, ItemStack::EMPTY, 0);
    if let TransactionData::UseItem(data) = &mut packet.transaction_data {
        data.block_position = lever;
    }
    client.handle_inventory_action(&player, packet, &mut crate::world::PacketRegions::default());
    assert!(LeverLikeProperties::from_state_id(world.get_block_state_id(&lever)).powered);
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_boat_shelf_click_rechecks_the_addressed_hand_after_interaction() -> TestResult {
    use super::vehicle_tests::outbound_packets_before_marker;
    use crate::block::entities::shelf::ShelfBlockEntity;
    use pumpkin_data::{
        block_properties::{AcaciaShelfLikeProperties, HorizontalFacing},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::inventory::Inventory;
    use pumpkin_protocol::java::{
        client::play::{CKeepAlive, CSetPlayerInventory},
        packet_decoder::TCPNetworkDecoder,
        server::play::SUseItemOn,
    };
    use pumpkin_util::math::position::BlockPos;

    struct SelectOtherSlot(AtomicBool);
    impl EventRwHandler<PlayerInteractEvent> for SelectOtherSlot {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.swap(false, Ordering::Relaxed) {
                    event.player.inventory().set_selected_slot(1);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let position = BlockPos::new(8, 63, 8);
    let mut properties = AcaciaShelfLikeProperties::default(&Block::OAK_SHELF);
    properties.facing = HorizontalFacing::North;
    chunk.set_block_absolute_y(8, 63, 8, properties.to_state_id(&Block::OAK_SHELF));
    let shelf = Arc::new(ShelfBlockEntity::new(position));
    world.add_block_entity(shelf.clone());
    let (player, peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let client = player.client.java().ok_or("Java player")?;
    let boat = ItemStack::new(1, &Item::OAK_BOAT);
    let stick = ItemStack::new(1, &Item::STICK);
    player.inventory().set_slot(0, boat.clone());
    player.inventory().set_slot(1, stick.clone());
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(
            Arc::new(SelectOtherSlot(AtomicBool::new(true))),
            EventPriority::Normal,
            None,
        );
    let click = |sequence| {
        client.handle_use_item_on(
            &player,
            &SUseItemOn {
                hand: 0.into(),
                position,
                face: 2.into(),
                cursor_pos: Vector3::new(0.5, 0.5, 0.0),
                inside_block: false,
                is_against_world_border: false,
                sequence,
            },
            &server,
        )
    };

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let slot_id = CSetPlayerInventory::to_id(CURRENT_MC_VERSION);
    assert!(client.try_send_packet(&CKeepAlive::new(1)));
    outbound_packets_before_marker(&mut decoder, slot_id).await?;
    click(1.into())?;
    assert!(client.try_send_packet(&CKeepAlive::new(2)));
    let corrections = outbound_packets_before_marker(&mut decoder, slot_id).await?;
    let correction = corrections
        .first()
        .ok_or("missing original hand correction")?;
    let mut payload = correction.payload.as_ref();
    assert_eq!(payload.get_var_int()?.0, 0);
    assert_eq!(payload.get_var_int()?.0, 1);
    assert_eq!(payload.get_var_int()?.0, i32::from(Item::OAK_BOAT.id));
    assert!(shelf.get_stack(1).is_empty());
    assert_eq!(player.inventory().get_slot(0).uid, boat.uid);
    assert_eq!(player.inventory().get_slot(1).uid, stick.uid);
    player.inventory().set_selected_slot(0);
    click(2.into())?;
    assert_eq!(shelf.get_stack(1).uid, boat.uid);
    assert!(player.inventory().get_slot(0).is_empty());
    assert_eq!(player.inventory().get_slot(1).uid, stick.uid);
    world.level.shutdown().await;
    Ok(())
}

fn bedrock_boat_click(
    player: &Arc<crate::entity::player::Player>,
    slot: i32,
    stack: &pumpkin_data::item_stack::ItemStack,
) -> TestResult {
    bedrock_boat_interaction(player, slot, stack, 1)
}

fn bedrock_boat_interaction(
    player: &Arc<crate::entity::player::Player>,
    slot: i32,
    stack: &pumpkin_data::item_stack::ItemStack,
    action: i32,
) -> TestResult {
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    client.handle_inventory_action(
        player,
        bedrock_use_item_transaction(slot, stack, action),
        &mut crate::world::PacketRegions::default(),
    );
    Ok(())
}

pub(super) fn bedrock_use_item_transaction(
    slot: i32,
    stack: &pumpkin_data::item_stack::ItemStack,
    action: i32,
) -> pumpkin_protocol::bedrock::server::inventory_transaction::SInventoryTransaction {
    use pumpkin_protocol::bedrock::{
        network_item::NetworkItemDescriptor,
        server::inventory_transaction::{
            HandSlot, SInventoryTransaction, TransactionData, UseItemTransactionData,
        },
    };
    use pumpkin_util::math::position::BlockPos;

    SInventoryTransaction {
        legacy_request_id: 0.into(),
        legacy_set_item_slots: Vec::new(),
        has_value: false,
        actions: Vec::new(),
        transaction_type: 2u32.into(),
        transaction_data: TransactionData::UseItem(UseItemTransactionData {
            action_type: action.into(),
            trigger_type: 0,
            block_position: BlockPos::new(8, 63, 8),
            block_face: 1,
            hot_bar_slot: slot.into(),
            hand: HandSlot::Mainhand,
            item_in_hand: NetworkItemDescriptor::from(stack),
            item_in_hand_network_id: None,
            player_position: BOAT_PLACEMENT_OFFSET.to_f32_lossy(),
            click_position: Vector3::default(),
            block_runtime_id: 0u32.into(),
            client_prediction: 0,
            client_cooldown_state: 0,
        }),
    }
}

fn bedrock_boat_legacy_responses(
    packets: &mut BedrockQueue,
) -> Result<Vec<(i32, u8)>, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        Packet,
        bedrock::client::item_stack_response::CItemStackResponse,
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketRead,
    };
    let mut responses = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CItemStackResponse::PACKET_ID
        {
            let mut payload = payload.as_ref();
            assert_eq!(VarUInt::read(&mut payload)?.0, 1);
            let status = u8::read(&mut payload)?;
            responses.push((VarInt::read(&mut payload)?.0, status));
        }
    }
    Ok(responses)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_requires_the_survival_debit_after_the_spawn_observer() -> TestResult {
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use pumpkin_data::{
        data_component_impl::{UseCooldownImpl, UseRemainderImpl},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_util::Hand;

    struct InvalidatePlacement {
        player: Arc<crate::entity::player::Player>,
        obstruction: Option<Arc<ChunkData>>,
        called: AtomicBool,
    }
    impl EventRwHandler<EntitySpawnEvent> for InvalidatePlacement {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::OAK_BOAT.id.to_string() {
                    if let Some(chunk) = &self.obstruction {
                        chunk.set_block_absolute_y(8, 64, 8, Block::OAK_FENCE.default_state.id);
                    } else {
                        let stack = self.player.inventory().held_item();
                        self.player
                            .inventory()
                            .set_held_item(ItemStack::EMPTY.clone());
                        self.player.inventory().set_stack_in_hand(Hand::Left, stack);
                    }
                    self.called.store(true, Ordering::Relaxed);
                }
            })
        }
    }

    for obstructed in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let chunk = boat_placement_platform(&world);
        let (player, _peer) = java_rider(&server, &world, "Notch")?;
        player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
        let mut stack = ItemStack::new(1, &Item::OAK_BOAT);
        stack.set_data_component(UseRemainderImpl {
            remainder: Some(ItemStack::new(1, &Item::STICK)),
        });
        stack.set_data_component(UseCooldownImpl {
            seconds: 5.0,
            cooldown_group: Some("minecraft:test_boat".to_owned()),
        });
        player.inventory().set_held_item(stack.clone());
        let listener = Arc::new(InvalidatePlacement {
            player: player.clone(),
            obstruction: obstructed.then_some(chunk),
            called: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .item_registry
            .on_use_with_rotation(&stack, &player, 0.0, 45.0, Hand::Right);
        assert!(listener.called.load(Ordering::Relaxed));
        let survivor = if obstructed {
            assert!(player.inventory().get_stack_in_hand(Hand::Left).is_empty());
            player.inventory().held_item()
        } else {
            assert!(player.inventory().held_item().is_empty());
            player.inventory().get_stack_in_hand(Hand::Left)
        };
        assert_eq!(survivor.uid, stack.uid);
        assert_eq!(survivor.item_count, 1);
        assert!(boat_placement_actors(&world).is_empty());
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
            0
        );
        assert!(!player.is_on_cooldown("minecraft:test_boat"));
        assert!(
            (0..PlayerInventory::MAIN_SIZE)
                .all(|slot| player.inventory().get_slot(slot).item != &Item::STICK)
        );
        assert_eq!(dropped_boat_remainders(&world), 0);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_rejects_a_replaced_stack_of_the_same_item() -> TestResult {
    use pumpkin_data::{
        data_component_impl::{EntityDataImpl, UseCooldownImpl},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let mut captured = ItemStack::new(1, &Item::BIRCH_BOAT);
    captured.set_data_component(EntityDataImpl {
        entity_type: Some(&EntityType::OAK_BOAT),
        nbt: None,
    });
    captured.set_data_component(UseCooldownImpl {
        seconds: 5.0,
        cooldown_group: Some("minecraft:test_boat".to_owned()),
    });
    player.inventory().set_held_item(captured.clone());
    let replacement = captured.copy_with_count(1);
    assert!(replacement.are_equal(&captured));
    assert_ne!(replacement.uid, captured.uid);
    player.inventory().set_held_item(replacement.clone());

    let place = |stack: &ItemStack| {
        server
            .item_registry
            .on_use_with_rotation(stack, &player, 0.0, 45.0, Hand::Right);
    };
    place(&captured);
    assert!(boat_placement_actors(&world).is_empty());
    assert_eq!(player.inventory().held_item().uid, replacement.uid);
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::BIRCH_BOAT.id));
    assert_eq!(uses(), 0);
    assert!(!player.is_on_cooldown("minecraft:test_boat"));

    place(&replacement);
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(uses(), 1);
    assert!(player.is_on_cooldown("minecraft:test_boat"));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_delivers_earned_remainder_after_stat_observer_moves_the_stack() -> TestResult
{
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_data::{
        data_component_impl::{MaxStackSizeImpl, UseRemainderImpl},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_util::Hand;

    struct MoveDebitedStack {
        remaining_boats: u8,
        called: AtomicBool,
    }
    impl EventRwHandler<PlayerStatisticIncrementEvent> for MoveDebitedStack {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let inventory = event.player.inventory();
                let reduced = inventory.held_item();
                if !self.called.swap(true, Ordering::Relaxed) {
                    assert_eq!(reduced.item_count, self.remaining_boats);
                    if self.remaining_boats == 0 {
                        assert!(reduced.is_empty());
                        inventory.set_slot(1, ItemStack::new(1, &Item::DIRT));
                    } else {
                        assert_eq!(reduced.item, &Item::OAK_BOAT);
                        inventory.set_stack_in_hand(Hand::Left, reduced);
                    }
                    inventory.set_held_item(ItemStack::new(1, &Item::DIRT));
                }
            })
        }
    }

    for count in [2, 1] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        boat_placement_platform(&world);
        let (player, _peer) = java_rider(&server, &world, "Notch")?;
        player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
        let mut stack = ItemStack::new(count, &Item::OAK_BOAT);
        stack.set_data_component(MaxStackSizeImpl { size: 2 });
        stack.set_data_component(UseRemainderImpl {
            remainder: Some(ItemStack::new(1, &Item::STICK)),
        });
        player.inventory().set_held_item(stack.clone());
        let listener = Arc::new(MoveDebitedStack {
            remaining_boats: count - 1,
            called: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<PlayerStatisticIncrementEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .item_registry
            .on_use_with_rotation(&stack, &player, 0.0, 45.0, Hand::Right);
        assert!(listener.called.load(Ordering::Relaxed));
        assert_eq!(player.inventory().held_item().item, &Item::DIRT);
        let remaining = player.inventory().get_stack_in_hand(Hand::Left);
        if count == 1 {
            assert!(remaining.is_empty());
            assert_eq!(player.inventory().get_slot(1).item, &Item::DIRT);
        } else {
            assert_eq!(remaining.item, &Item::OAK_BOAT);
            assert_eq!(remaining.item_count, 1);
        }
        assert_eq!(boat_placement_actors(&world).len(), 1);
        assert_eq!(
            (0..PlayerInventory::MAIN_SIZE)
                .map(|slot| player.inventory().get_slot(slot))
                .filter(|stack| stack.item == &Item::STICK)
                .map(|stack| usize::from(stack.item_count))
                .sum::<usize>(),
            1,
        );
        assert_eq!(dropped_boat_remainders(&world), 0);
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
            1
        );
        world.level.shutdown().await;
    }
    Ok(())
}

fn dropped_boat_remainders(world: &World) -> usize {
    world
        .entities
        .load()
        .iter()
        .filter_map(|entity| {
            let item = entity
                .cast_any()
                .downcast_ref::<crate::entity::item::ItemEntity>()?;
            let stack = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (stack.item == &pumpkin_data::item::Item::STICK)
                .then_some(usize::from(stack.item_count))
        })
        .sum()
}

struct ReplaceDuringHandUpdate {
    player: Arc<crate::entity::player::Player>,
    called: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for ReplaceDuringHandUpdate {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_inventory::inventory::Inventory;
        use pumpkin_protocol::{
            ClientPacket,
            codec::item_stack_seralizer::ItemStackSerializer,
            java::client::play::{CSetContainerContent, CSetContainerSlot, CSetPlayerInventory},
        };
        Box::pin(async move {
            let targeted = event.packet_id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION);
            if !targeted || self.called.swap(true, Ordering::Relaxed) {
                return;
            }
            let new = ItemStack::new(1, &Item::DIAMOND);
            self.player.inventory().set_held_item(new.clone());
            self.player.sync_hand_slot(0, new);
            let marker = ItemStackSerializer::from(ItemStack::new(1, &Item::DIRT));
            let mut physical = Vec::new();
            let mut personal = Vec::new();
            let mut active = Vec::new();
            let mut unrelated = Vec::new();
            let mut snapshot = Vec::new();
            let window = {
                let screen = self
                    .player
                    .current_screen_handler
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let screen = screen.lock().unwrap_or_else(PoisonError::into_inner);
                let inventory: Arc<dyn Inventory> = self.player.inventory().clone();
                let slot = screen.get_slot_index(&inventory, 0);
                assert_eq!(slot, Some(54));
                assert_ne!(screen.sync_id(), 0);
                screen.sync_id() as i8
            };
            assert!(
                CSetContainerSlot::new(window, 1, 54, &marker)
                    .write_packet_data(&mut active, &CURRENT_MC_VERSION)
                    .is_ok()
            );
            assert!(
                CSetPlayerInventory::new(0.into(), &marker)
                    .write_packet_data(&mut physical, &CURRENT_MC_VERSION)
                    .is_ok()
            );
            assert!(
                CSetContainerSlot::new(0, 1, 36, &marker)
                    .write_packet_data(&mut personal, &CURRENT_MC_VERSION)
                    .is_ok()
            );
            assert!(
                CSetPlayerInventory::new(
                    1.into(),
                    &ItemStackSerializer::from(ItemStack::new(1, &Item::STICK))
                )
                .write_packet_data(&mut unrelated, &CURRENT_MC_VERSION)
                .is_ok()
            );
            let empty = ItemStackSerializer::from(ItemStack::EMPTY.clone());
            let personal_slots: [_; 46] = std::array::from_fn(|slot| {
                ItemStackSerializer::from(if slot == 36 {
                    ItemStack::new(1, &Item::DIRT)
                } else {
                    ItemStack::EMPTY.clone()
                })
            });
            assert!(
                CSetContainerContent::new(0.into(), 1.into(), &personal_slots, &empty)
                    .write_packet_data(&mut snapshot, &CURRENT_MC_VERSION)
                    .is_ok()
            );
            event.extra_packets.extend([
                (
                    CSetPlayerInventory::to_id(CURRENT_MC_VERSION),
                    physical.into(),
                ),
                (
                    CSetContainerSlot::to_id(CURRENT_MC_VERSION),
                    personal.into(),
                ),
                (CSetContainerSlot::to_id(CURRENT_MC_VERSION), active.into()),
                (
                    CSetContainerContent::to_id(CURRENT_MC_VERSION),
                    snapshot.into(),
                ),
                (
                    CSetPlayerInventory::to_id(CURRENT_MC_VERSION),
                    unrelated.into(),
                ),
            ]);
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_boat_hand_replacement_follows_all_plugin_slot_aliases() -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::java::client::play::CKeepAlive;
    use pumpkin_util::Hand;

    struct OpenPlacedChestBoat(AtomicBool);
    impl EventRwHandler<PlayerStatisticIncrementEvent> for OpenPlacedChestBoat {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.load(Ordering::Relaxed) {
                    return;
                }
                let world = event.player.world();
                let entities = world.entities.load();
                let boat = entities.iter().find_map(|entity| {
                    (entity.get_entity().entity_type == &EntityType::OAK_CHEST_BOAT)
                        .then(|| entity.cast_any().downcast_ref::<BoatEntity>())
                        .flatten()
                });
                if let Some(boat) = boat {
                    self.0.store(
                        boat.open_custom_inventory_screen(&event.player),
                        Ordering::Relaxed,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, peer) = java_equipment_watcher(&server, &world)?;
    boat_placement_platform(&world);
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let open = Arc::new(OpenPlacedChestBoat(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            open.clone(),
            EventPriority::Normal,
            None,
        );
    let observer = Arc::new(ReplaceDuringHandUpdate {
        player: player.clone(),
        called: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

    let old = ItemStack::new(1, &Item::OAK_CHEST_BOAT);
    player.inventory().set_held_item(old.clone());
    server
        .item_registry
        .on_use_with_rotation(&old, &player, 0.0, 45.0, Hand::Right);
    assert!(open.0.load(Ordering::Relaxed));
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    assert!(observer.called.load(Ordering::Relaxed));
    assert_eq!(player.inventory().held_item().item, &Item::DIAMOND);
    let client = player.client.java().ok_or("Java player")?;
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let updates = read_boat_hand_updates(peer).await?;
    assert_eq!(updates.hand, Some(&Item::DIAMOND));
    // Plugin extras are part of the original writer batch. The reentrant hand
    // update must supersede all four aliases, including the personal snapshot.
    let replacement = updates
        .items
        .iter()
        .position(|item| *item == &Item::DIAMOND)
        .ok_or("missing hand replacement")?;
    let (before, after) = updates.items.split_at(replacement);
    assert_eq!(
        before
            .iter()
            .filter(|item| item.id == Item::DIRT.id)
            .count(),
        4
    );
    assert!(before.contains(&&Item::STICK));
    assert!(!after.contains(&&Item::DIRT));
    assert!(!updates.items.contains(&&Item::OAK_CHEST_BOAT));
    world.level.shutdown().await;
    Ok(())
}

#[derive(Default)]
struct BoatHandUpdates {
    items: Vec<&'static pumpkin_data::item::Item>,
    hand: Option<&'static pumpkin_data::item::Item>,
}

async fn read_boat_hand_updates(
    peer: tokio::io::DuplexStream,
) -> Result<BoatHandUpdates, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        codec::item_stack_seralizer::ItemStackSerializer,
        java::{
            client::play::{
                CKeepAlive, CSetContainerContent, CSetContainerSlot, CSetPlayerInventory,
            },
            packet_decoder::TCPNetworkDecoder,
        },
    };

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut updates = BoatHandUpdates::default();
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                if payload.get_i64_be()? == i64::MIN {
                    continue;
                }
                return Ok(updates);
            }
            let targets_hand = if packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION) {
                payload.get_var_int()?.0 == 0
            } else if packet.id == CSetContainerSlot::to_id(CURRENT_MC_VERSION) {
                let window = payload.get_container_id(&CURRENT_MC_VERSION)?.0;
                payload.get_var_int()?;
                let slot = payload.get_i16_be()?;
                (window == 0 && slot == 36) || (window > 0 && slot == 54)
            } else if packet.id == CSetContainerContent::to_id(CURRENT_MC_VERSION) {
                let window = payload.get_container_id(&CURRENT_MC_VERSION)?.0;
                if window != 0 {
                    continue;
                }
                payload.get_var_int()?;
                let count = payload.get_var_int()?.0;
                for slot in 0..count.min(37) {
                    let stack =
                        ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                    if slot == 36 {
                        updates.hand = Some(stack.0.item);
                        updates.items.push(stack.0.item);
                    }
                }
                continue;
            } else {
                continue;
            };
            let stack = ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
            if targets_hand {
                updates.hand = Some(stack.0.item);
            }
            updates.items.push(stack.0.item);
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_rechecks_ray_reach_after_a_same_world_move() -> TestResult {
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_util::Hand;

    struct MoveDuringSpawn {
        player: Arc<crate::entity::player::Player>,
        enabled: AtomicBool,
    }
    impl EventRwHandler<EntitySpawnEvent> for MoveDuringSpawn {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.enabled.load(Ordering::Relaxed) {
                    self.player
                        .get_entity()
                        .set_pos(BOAT_PLACEMENT_OFFSET.add_raw(32.0, 0.0, 0.0));
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    let boat = server
        .item_registry
        .boat_item(Item::BAMBOO_RAFT.id)
        .ok_or("bamboo raft")?;
    let stack = ItemStack::new(1, &Item::BAMBOO_RAFT);
    player.inventory().set_held_item(stack.clone());
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let observer = Arc::new(MoveDuringSpawn {
        player: player.clone(),
        enabled: AtomicBool::new(true),
    });
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(observer.clone(), EventPriority::Normal, None);
    assert!(!boat.place_from_hand(&stack, &player, 0.0, 45.0, Hand::Right));
    assert_eq!(player.inventory().held_item().uid, stack.uid);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::BAMBOO_RAFT.id)),
        0
    );
    assert!(
        world
            .entities
            .load()
            .iter()
            .all(|entity| entity.get_entity().entity_type != &EntityType::BAMBOO_RAFT)
    );

    observer.enabled.store(false, Ordering::Relaxed);
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    assert!(boat.place_from_hand(&stack, &player, 0.0, 45.0, Hand::Right));
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::BAMBOO_RAFT.id)),
        1
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_rejects_a_water_target_removed_during_spawn() -> TestResult {
    check_boat_spawn_revalidation(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_rejects_an_eye_obstruction_added_during_spawn() -> TestResult {
    check_boat_spawn_revalidation(true).await
}

async fn check_boat_spawn_revalidation(obstructs_eye: bool) -> TestResult {
    use crate::{
        entity::player::Player, plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
    };
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_util::Hand;

    const PLACER_POS: Vector3<f64> = Vector3::new(8.5, 66.0, 8.5);

    enum SpawnChange {
        DrainWater(Arc<ChunkData>),
        ObstructEye(Arc<Player>),
    }

    struct ChangeBoatTarget {
        change: SpawnChange,
        ran: AtomicBool,
    }
    impl EventRwHandler<EntitySpawnEvent> for ChangeBoatTarget {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type != EntityType::OAK_BOAT.id.to_string()
                    || self.ran.swap(true, Ordering::Relaxed)
                {
                    return;
                }
                match &self.change {
                    SpawnChange::DrainWater(chunk) => {
                        chunk.set_block_absolute_y(8, 64, 8, Block::AIR.default_state.id);
                    }
                    SpawnChange::ObstructEye(blocker) => blocker.get_entity().set_pos(PLACER_POS),
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(PLACER_POS);
    let blocker = if obstructs_eye {
        Some(java_rider(&server, &world, "jeb_")?)
    } else {
        None
    };
    let parked = PLACER_POS.add_raw(7.0, 0.0, 0.0);
    let change = if let Some((blocker, _)) = &blocker {
        blocker.get_entity().set_pos(parked);
        SpawnChange::ObstructEye(blocker.clone())
    } else {
        SpawnChange::DrainWater(chunk.clone())
    };
    let observer = Arc::new(ChangeBoatTarget {
        change,
        ran: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(observer.clone(), EventPriority::Normal, None);

    let boat = server
        .item_registry
        .boat_item(Item::OAK_BOAT.id)
        .ok_or("Oak boat")?;
    let stack = ItemStack::new(1, &Item::OAK_BOAT);
    player.inventory().set_held_item(stack.clone());
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id));
    assert!(!boat.place_from_hand(&stack, &player, 0.0, 90.0, Hand::Right));
    assert!(observer.ran.load(Ordering::Relaxed));
    assert!(boat_placement_actors(&world).is_empty());
    assert_eq!(uses(), 0);
    assert_eq!(player.inventory().held_item().uid, stack.uid);

    if let Some((blocker, _)) = &blocker {
        blocker.get_entity().set_pos(parked);
    } else {
        chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    }
    assert!(boat.place_from_hand(&stack, &player, 0.0, 90.0, Hand::Right));
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert_eq!(uses(), 1);
    assert!(player.inventory().held_item().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_boat_air_swing_stays_in_the_placement_world() -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_protocol::java::server::play::SUseItem;

    struct DepartAfterPlacement(Arc<World>);
    impl EventRwHandler<PlayerStatisticIncrementEvent> for DepartAfterPlacement {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.player.get_entity().world.store(self.0.clone());
            })
        }
    }

    let origin_folder = tempfile::tempdir()?;
    let destination_folder = tempfile::tempdir()?;
    let (server, origin) = vehicle_world(&origin_folder).await?;
    let (_destination_server, destination) = vehicle_world(&destination_folder).await?;
    boat_placement_platform(&origin).set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    let (placer, _peer) = java_rider(&server, &origin, "Notch")?;
    placer.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    placer
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::OAK_BOAT));
    placer.last_attacked_ticks.store(20, Ordering::Relaxed);
    let client = placer.client.java().ok_or("Java placer")?;
    client.handle_use_item(
        &placer,
        &SUseItem {
            hand: 0.into(),
            sequence: 1.into(),
            yaw: 0.0,
            pitch: 45.0,
        },
        &server,
    );
    let boats = boat_placement_actors(&origin);
    assert_eq!(boats.len(), 1);
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 0);
    origin.remove_entity(boats.first().ok_or("Control boat")?.as_ref());
    placer
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::OAK_BOAT));
    placer.last_attacked_ticks.store(20, Ordering::Relaxed);

    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            Arc::new(DepartAfterPlacement(destination.clone())),
            EventPriority::Normal,
            None,
        );
    client.handle_use_item(
        &placer,
        &SUseItem {
            hand: 0.into(),
            sequence: 2.into(),
            yaw: 0.0,
            pitch: 45.0,
        },
        &server,
    );
    assert!(Arc::ptr_eq(&placer.world(), &destination));
    assert_eq!(boat_placement_actors(&origin).len(), 1);
    assert!(boat_placement_actors(&destination).is_empty());
    assert!(placer.inventory().held_item().is_empty());
    assert_eq!(
        placer.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id)),
        2
    );
    assert_eq!(placer.last_attacked_ticks.load(Ordering::Relaxed), 20);
    destination.level.shutdown().await;
    origin.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_air_use_cannot_place_in_a_world_selected_by_the_interact_callback() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_protocol::java::server::play::SUseItem;

    struct MoveBoatPlacer(Arc<World>);
    impl EventRwHandler<PlayerInteractEvent> for MoveBoatPlacer {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                // Complete the transfer before returning so the destination already
                // owns the session when the original interaction resumes.
                let player = &event.player;
                assert!(player.world().remove_player(player, false).await.is_some());
                player.get_entity().set_world(self.0.clone());
                assert!(self.0.add_player(player).is_ok());
            })
        }
    }

    let origin_folder = tempfile::tempdir()?;
    let destination_folder = tempfile::tempdir()?;
    let (origin_server, origin) = vehicle_world(&origin_folder).await?;
    let (destination_server, destination) = vehicle_world(&destination_folder).await?;
    boat_placement_platform(&origin).set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    boat_placement_platform(&destination).set_block_absolute_y(
        8,
        64,
        8,
        Block::WATER.default_state.id,
    );
    origin_server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(
            Arc::new(MoveBoatPlacer(destination.clone())),
            EventPriority::Normal,
            None,
        );
    let (java, _peer) = java_rider(&origin_server, &origin, "Notch")?;
    let (bedrock, _packets) = bedrock_rider(&origin_server, &origin, "jeb_").await?;

    for player in [&java, &bedrock] {
        player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
        player.get_entity().set_rotation(0.0, 45.0);
        let stack = ItemStack::new(1, &Item::OAK_BOAT);
        player.inventory().set_held_item(stack.clone());
        let use_boat = |server: &Arc<Server>, sequence: i32| {
            let Some(client) = player.client.java() else {
                return bedrock_boat_click(player, 0, &stack);
            };
            client.handle_use_item(
                player,
                &SUseItem {
                    hand: 0.into(),
                    sequence: sequence.into(),
                    yaw: 0.0,
                    pitch: 45.0,
                },
                server,
            );
            Ok(())
        };
        let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_BOAT.id));
        assert!(Arc::ptr_eq(&player.world(), &origin));
        use_boat(&origin_server, 1)?;
        assert!(Arc::ptr_eq(&player.world(), &destination));
        assert!(boat_placement_actors(&origin).is_empty());
        assert!(boat_placement_actors(&destination).is_empty());
        assert_eq!(uses(), 0);
        assert_eq!(player.inventory().held_item().uid, stack.uid);

        use_boat(&destination_server, 2)?;
        let boats = boat_placement_actors(&destination);
        assert_eq!(boats.len(), 1);
        assert_eq!(uses(), 1);
        assert!(player.inventory().held_item().is_empty());
        destination.remove_entity(boats.first().ok_or("Placed boat")?.as_ref());
        // Keep the first rider out of the next edition's placement ray.
        assert!(destination.remove_player(player, false).await.is_some());
    }
    if let Some(client) = bedrock.client.bedrock() {
        client.clear_player();
        client.close().await;
    }
    destination.level.shutdown().await;
    origin.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The two editions share the protected block interaction and spectator state fixture."
)]
async fn vehicle_spectator_block_use_observes_the_veto_and_current_mode() -> TestResult {
    use crate::block::entities::{chest::ChestBlockEntity, decorated_pot::DecoratedPotBlockEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::{
        bedrock::server::inventory_transaction::TransactionData, java::server::play::SUseItemOn,
    };
    use pumpkin_util::{GameMode, math::position::BlockPos};

    struct SpectatorClick {
        veto: AtomicBool,
        pot: BlockPos,
    }
    impl EventRwHandler<PlayerInteractEvent> for SpectatorClick {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.clicked_pos == Some(self.pot) {
                    event.player.gamemode.store(GameMode::Spectator);
                } else {
                    event.cancelled = self.veto.load(Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let pot_pos = BlockPos::new(8, 63, 8);
    let chest_pos = BlockPos::new(9, 63, 8);
    chunk.set_block_absolute_y(8, 63, 8, Block::DECORATED_POT.default_state.id);
    chunk.set_block_absolute_y(9, 63, 8, Block::CHEST.default_state.id);
    let pot = Arc::new(DecoratedPotBlockEntity::new(pot_pos));
    world.add_block_entity(pot.clone());
    world.add_block_entity(Arc::new(ChestBlockEntity::new(chest_pos)));
    let (java, _peer) = java_rider(&server, &world, "Notch")?;
    let (bedrock, mut packets) = bedrock_rider(&server, &world, "jeb_").await?;
    let java_client = java.client.java().ok_or("Java player")?;
    let bedrock_client = bedrock.client.bedrock().ok_or("Bedrock player")?;
    for player in [&java, &bedrock] {
        player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    }
    let stack = ItemStack::new(1, &Item::OAK_BOAT);
    java.inventory().set_held_item(stack.clone());
    bedrock.inventory().set_held_item(stack.clone());
    bedrock.gamemode.store(GameMode::Spectator);
    let observer = Arc::new(SpectatorClick {
        veto: AtomicBool::new(true),
        pot: pot_pos,
    });
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(observer.clone(), EventPriority::Normal, None);

    java_client.handle_use_item_on(
        &java,
        &SUseItemOn {
            hand: 0.into(),
            position: pot_pos,
            face: 1.into(),
            cursor_pos: Vector3::default(),
            inside_block: false,
            is_against_world_border: false,
            sequence: 1.into(),
        },
        &server,
    )?;
    assert_eq!(java.gamemode.load(), GameMode::Spectator);
    assert_eq!(java.inventory().held_item().uid, stack.uid);
    assert!(pot.get_item().is_none_or(|item| item.is_empty()));

    let click_chest = |id| {
        let mut packet = bedrock_use_item_transaction(0, &stack, 0);
        packet.legacy_request_id = pumpkin_protocol::codec::var_int::VarInt(id);
        if let TransactionData::UseItem(data) = &mut packet.transaction_data {
            data.block_position = chest_pos;
        }
        bedrock_client.handle_inventory_action(
            &bedrock,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
    };
    let window_type = || {
        bedrock
            .current_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .window_type()
    };
    let original_window = window_type();
    click_chest(-7);
    assert_eq!(window_type(), original_window);
    assert_eq!(bedrock_boat_legacy_responses(&mut packets)?, [(-7, 1)]);
    observer.veto.store(false, Ordering::Relaxed);
    click_chest(-9);
    assert_ne!(window_type(), original_window);
    assert_eq!(bedrock_boat_legacy_responses(&mut packets)?, [(-9, 0)]);
    assert_eq!(bedrock.inventory().held_item().uid, stack.uid);
    bedrock_client.clear_player();
    bedrock_client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "The same offhand stack is tested before and after its cooldown."
)]
async fn bedrock_boat_offhand_firework_commits_before_spawn_observers() -> TestResult {
    use pumpkin_data::{
        data_component_impl::{UseCooldownImpl, UseRemainderImpl},
        item::Item,
        item_stack::ItemStack,
        statistic::StatisticCategory,
    };
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_protocol::{
        bedrock::server::inventory_transaction::{HandSlot, TransactionData},
        java::client::play::CSpawnEntity,
    };

    const GROUP: &str = "minecraft:vehicle_rocket_test";

    struct MoveRocketSource {
        rider: Arc<crate::entity::player::Player>,
        saw_consumed_source: AtomicBool,
        saw_cooldown: AtomicBool,
    }
    impl EventRwHandler<PacketSentEvent> for MoveRocketSource {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSpawnEntity::to_id(CURRENT_MC_VERSION)
                    && let Ok(id) = event.payload.as_ref().get_var_int()
                    && let Some(tracked) =
                        self.rider.world().entity_tracker.get_tracked_entity(id.0)
                    && tracked.entity.get_entity().entity_type == &EntityType::FIREWORK_ROCKET
                {
                    let inventory = self.rider.inventory();
                    self.saw_cooldown
                        .store(self.rider.is_on_cooldown(GROUP), Ordering::Relaxed);
                    // The writer can observe the debit before or after the paper
                    // replaces the empty hand. Move only the stack we actually saw.
                    let slot = PlayerInventory::OFF_HAND_SLOT;
                    for _ in 0..2 {
                        let offhand = inventory.get_slot(slot);
                        if !offhand.is_empty() && offhand.get_item() != &Item::PAPER {
                            break;
                        }
                        if inventory.replace_slot_if_same(
                            slot,
                            &offhand,
                            ItemStack::new(1, &Item::STICK),
                        ) {
                            inventory.set_slot(2, offhand);
                            self.saw_consumed_source.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (watcher, _peer) = java_equipment_watcher(&server, &world)?;
    mark_origin_chunk_sent(&watcher);
    boat_placement_platform(&world);
    let (player, _packets) = bedrock_rider(&server, &world, "jeb_").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let boat = ItemStack::new(1, &Item::OAK_BOAT);
    let mut rocket = ItemStack::new(1, &Item::FIREWORK_ROCKET);
    rocket.set_data_component(UseCooldownImpl {
        seconds: 2.0,
        cooldown_group: Some(GROUP.to_owned()),
    });
    rocket.set_data_component(UseRemainderImpl {
        remainder: Some(ItemStack::new(1, &Item::PAPER)),
    });
    player.inventory().set_held_item(boat.clone());
    player
        .inventory()
        .set_slot(PlayerInventory::OFF_HAND_SLOT, rocket.clone());
    let observer = Arc::new(MoveRocketSource {
        rider: player.clone(),
        saw_consumed_source: AtomicBool::new(false),
        saw_cooldown: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    let client = player.client.bedrock().ok_or("Bedrock rider")?;
    let click = || -> TestResult {
        let mut packet = bedrock_use_item_transaction(0, &rocket, 0);
        let TransactionData::UseItem(data) = &mut packet.transaction_data else {
            return Err("expected Bedrock block use".into());
        };
        data.hand = HandSlot::Offhand;
        data.item_in_hand_network_id = Some(rocket.uid);
        client.handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
        Ok(())
    };
    player.start_cooldown(GROUP.to_owned(), 20);
    click()?;
    assert_eq!(
        player
            .inventory()
            .get_slot(PlayerInventory::OFF_HAND_SLOT)
            .uid,
        rocket.uid
    );
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::FIREWORK_ROCKET.id)),
        0
    );
    assert!(!observer.saw_consumed_source.load(Ordering::Relaxed));
    assert!(player.inventory().get_slot(1).is_empty());
    player.tick_counter.store(20, Ordering::Relaxed);
    click()?;
    java_writer_fence(watcher.client.java().ok_or("Java watcher")?).await?;
    assert!(observer.saw_cooldown.load(Ordering::Relaxed));
    assert!(observer.saw_consumed_source.load(Ordering::Relaxed));

    assert_eq!(player.inventory().held_item().uid, boat.uid);
    let [first, second] = [1, 2].map(|slot| player.inventory().get_slot(slot));
    assert_ne!(first.is_empty(), second.is_empty());
    let remainder = if first.is_empty() { second } else { first };
    assert_eq!(remainder.get_item(), &Item::PAPER);
    assert_eq!(remainder.item_count, 1);
    assert_eq!(
        player
            .inventory()
            .get_slot(PlayerInventory::OFF_HAND_SLOT)
            .get_item(),
        &Item::STICK
    );
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::FIREWORK_ROCKET.id)),
        1
    );
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_shares_cooldown_between_equivalent_group_names() -> TestResult {
    use crate::entity::player::ItemCooldown;
    use pumpkin_data::{data_component_impl::UseCooldownImpl, item::Item, item_stack::ItemStack};
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (player, _peer) = java_rider(&server, &world, "Notch")?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let [first, second] = ["fleet", "minecraft:fleet"].map(|group| {
        let mut stack = ItemStack::new(1, &Item::OAK_BOAT);
        stack.set_data_component(UseCooldownImpl {
            seconds: 5.0,
            cooldown_group: Some(group.to_owned()),
        });
        stack
    });
    let place = |stack: &ItemStack| {
        server
            .item_registry
            .on_use_with_rotation(stack, &player, 0.0, 45.0, Hand::Right);
    };
    player.inventory().set_held_item(first.clone());
    place(&first);
    let boats = boat_placement_actors(&world);
    assert_eq!(boats.len(), 1);
    assert!(player.inventory().held_item().is_empty());
    assert!(player.is_on_cooldown("fleet"));
    // Keep the placement ray clear so only the shared cooldown can reject the next hull.
    let hull = boats.first().ok_or("Missing first boat")?.get_entity();
    hull.set_pos(hull.pos.load().add_raw(4.0, 0.0, 0.0));

    player.inventory().set_held_item(second.clone());
    place(&second);
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert_eq!(player.inventory().held_item().uid, second.uid);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert!(player.is_on_cooldown("minecraft:fleet"));

    player.tick_counter.fetch_add(100, Ordering::Relaxed);
    // Native plugins can still write a qualified key directly into the public map.
    player
        .item_cooldowns
        .lock()
        .map_err(|_| "Cooldown lock poisoned")?
        .insert(
            "minecraft:fleet".to_owned(),
            ItemCooldown {
                start_tick: player.tick_counter.load(Ordering::Relaxed),
                duration: 100,
            },
        );
    let from_native_group = first.copy_with_count(1);
    player.inventory().set_held_item(from_native_group.clone());
    place(&from_native_group);
    assert_eq!(boat_placement_actors(&world).len(), 1);
    assert_eq!(player.inventory().held_item().uid, from_native_group.uid);
    assert_eq!(player.get_item_cooldown("fleet"), Some(100));

    player.tick_counter.fetch_add(100, Ordering::Relaxed);
    place(&from_native_group);
    assert_eq!(boat_placement_actors(&world).len(), 2);
    assert!(player.inventory().held_item().is_empty());

    player.start_cooldown("minecraft:fleet".to_owned(), 45);
    let (qualified, bare) = {
        let cooldowns = player
            .item_cooldowns
            .lock()
            .map_err(|_| "Cooldown lock poisoned")?;
        (
            cooldowns.contains_key("minecraft:fleet"),
            cooldowns.contains_key("fleet"),
        )
    };
    assert!(qualified);
    assert!(!bare);
    assert_eq!(player.get_item_cooldown("fleet"), Some(45));

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn boat_and_raft_pick_up_nearby_pigs_without_a_driver() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 2..=13 {
        for z in 2..=13 {
            chunk.set_block_absolute_y(x, 62, z, Block::STONE.default_state.id);
            chunk.set_block_absolute_y(x, 63, z, Block::WATER.default_state.id);
        }
    }
    let origin = Vector2::new(0, 0);
    world.level.loaded_chunks.insert(origin, chunk);
    *world
        .active_chunks
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Arc::new(std::iter::once(origin).collect());

    for (kind, offset) in [
        (&EntityType::OAK_BOAT, 5.5),
        (&EntityType::BAMBOO_RAFT, 10.5),
    ] {
        let start = Vector3::new(offset, 63.55, offset);
        let boat = Arc::new(BoatEntity::new(Entity::new(world.clone(), start, kind)));
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            start.add_raw(0.8, 0.0, 0.0),
            &EntityType::PIG,
        ));
        world.spawn_entity(boat.clone());
        world.spawn_entity(pig.clone());
        boat.tick(boat.as_ref(), &server);
        assert_mounted(boat.get_entity(), pig.get_entity());
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_remount_keeps_new_driver_input() -> TestResult {
    use crate::entity::vehicle::boat::BedrockPaddleInput;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    prepare_boat_pool(&world);
    let (driver, _packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let boat = mount_bedrock_boat(&world, &driver);
    let hull = boat.get_entity();
    let previous = boat.bedrock_attachment(&driver);
    hull.remove_passenger_sync(driver.get_entity().entity_id);
    hull.add_passenger_silently(boat.clone(), driver.clone());
    assert_mounted(hull, driver.get_entity());
    client.handle_player_auth_input(
        &driver,
        vehicle_prediction_input(boat.as_ref(), 2, Some(InputData::Up)),
        &server,
    );

    // Both operations started with the attachment before the remount.
    boat.set_bedrock_paddle_input(
        &driver,
        previous,
        1,
        BedrockPaddleInput::Analog([0.0; 2]),
        None,
    );
    driver.set_movement_locked(true);
    boat.discard_bedrock_input(&driver, previous);
    driver.set_movement_locked(false);
    boat.tick(boat.as_ref(), &server);
    assert_eq!(
        boat.bedrock_motion_tick(&driver, hull.vehicle_motion_epoch())
            .map(|tick| tick.0),
        Some(2)
    );

    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_locked_cart_rider_needs_no_player_teleport() -> TestResult {
    use crate::entity::vehicle::minecart::AbstractMinecart;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::MINECART,
    )));
    world.spawn_entity(cart.clone());
    let carrier = cart.get_entity();
    carrier.add_passenger(cart.clone(), driver.clone());
    assert_mounted(carrier, driver.get_entity());
    driver.set_movement_locked(true);
    let movement = crate::entity::player::ClientMove {
        position: Some(CENTER),
        yaw: Some(45.0),
        pitch: None,
        head_yaw: None,
        on_ground: false,
        horizontal_collision: false,
    };
    assert_eq!(
        driver.apply_client_move(&server, movement),
        crate::entity::player::ClientMoveOutcome::Ignored
    );
    assert!(
        driver
            .awaiting_teleport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    assert_mounted(carrier, driver.get_entity());

    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_vehicle_transfer_yields_to_a_source_world_teleport() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let destination = Vector3::new(0.5, 100.0, 0.5);
    let original = Entity::new(nether.clone(), destination, &EntityType::MINECART);
    let loaded = load_saved_vehicle(&nether, &original)?;
    let [cart] = loaded.as_slice() else {
        return Err("Missing destination cart".into());
    };
    // A dismount callback can queue a teleport before the carrier creates its future.
    let stale = crate::entity::player::VehicleTransfer::capture(
        &player,
        &world,
        player.get_entity().riding_revision(),
    );
    let newer = player.get_entity().invalidate_pending_teleports();
    assert!(
        player
            .transfer_with_vehicle(
                super::portal::TeleportTransition::absolute(
                    nether.clone(),
                    destination,
                    None,
                    None
                ),
                TeleportCause::Unknown,
                Some(crate::entity::TransferredSeat::capture(
                    cart.get_entity(),
                    Arc::default()
                )),
                stale,
            )
            .is_none()
    );
    assert_eq!(player.get_entity().teleport_revision(), newer);
    // Hold the same future that the carrier hands to the client's task queue.
    let transfer = player
        .transfer_with_vehicle(
            super::portal::TeleportTransition::absolute(nether.clone(), destination, None, None),
            TeleportCause::Unknown,
            Some(crate::entity::TransferredSeat::capture(
                cart.get_entity(),
                Arc::default(),
            )),
            crate::entity::player::VehicleTransfer::capture(
                &player,
                &world,
                player.get_entity().riding_revision(),
            ),
        )
        .ok_or("Missing source session")?;
    let replacement = CENTER.add_raw(4.0, 0.0, 0.0);
    player.request_teleport(replacement, 0.0, 0.0);
    transfer.await;
    assert!(Arc::ptr_eq(&player.world(), &world));
    assert_eq!(player.get_entity().pos.load(), replacement);
    assert!(nether.pending_mounts.is_empty());
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn world_transfer_reserves_the_session_before_plugin_callbacks() -> TestResult {
    use crate::plugin::api::events::player::player_change_world::PlayerChangeWorldEvent;
    use pumpkin_data::dimension::Dimension;
    use tokio::sync::Notify;

    #[derive(Default)]
    struct PauseChange {
        entered: Notify,
        resume: Notify,
    }
    impl EventRwHandler<PlayerChangeWorldEvent> for PauseChange {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerChangeWorldEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.entered.notify_one();
                self.resume.notified().await;
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    let (player, _packets) = bedrock_rider(&server, &world, "Rider").await?;
    let pause = Arc::new(PauseChange::default());
    server
        .plugin_manager
        .register_blocking::<PlayerChangeWorldEvent, _>(pause.clone(), EventPriority::Normal, None);
    let id = player.gameprofile.id;
    // Keep a competing login alive until the transfer has finished. Claiming
    // the UUID after the event used to abandon the approved change here.
    let transfer = player.teleport_world(nether.clone(), CENTER, None, None);
    let login = async {
        pause.entered.notified().await;
        let claim = server.player_data_storage.begin_login(id);
        pause.resume.notify_one();
        claim
    };
    let ((), competing) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(transfer, login)
    })
    .await?;
    assert!(Arc::ptr_eq(&player.world(), &nether));
    assert!(world.get_player_by_uuid(id).is_none());
    assert!(
        nether
            .get_player_by_uuid(id)
            .is_some_and(|registered| Arc::ptr_eq(&registered, &player))
    );
    assert!(competing.is_none());
    assert!(server.player_data_storage.begin_login(id).is_some());
    let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_world_transfer_preserves_pairing_during_the_event() -> TestResult {
    use crate::plugin::api::events::player::player_change_world::PlayerChangeWorldEvent;
    use pumpkin_data::dimension::Dimension;

    struct PairAndCancel(i32);
    impl EventRwHandler<PlayerChangeWorldEvent> for PairAndCancel {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerChangeWorldEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = true;
                if let Some(tracker) = event
                    .previous_world
                    .entity_tracker
                    .get_tracked_entity(self.0)
                {
                    tracker.add_pairing(&event.player);
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let original = Entity::new(world.clone(), CENTER, &EntityType::MINECART);
    read_saved_attachment(&player, &original);
    let loaded = load_saved_vehicle(&world, &original)?;
    let [cart] = loaded.as_slice() else {
        return Err("Missing source minecart".into());
    };
    server
        .plugin_manager
        .register_blocking::<PlayerChangeWorldEvent, _>(
            Arc::new(PairAndCancel(cart.get_entity().entity_id)),
            EventPriority::Normal,
            None,
        );
    let id = player.gameprofile.id;
    let login = server
        .player_data_storage
        .begin_login(id)
        .ok_or("Missing competing login")?;
    player
        .teleport_world(nether.clone(), CENTER, None, None)
        .await;
    // An unavailable transfer must not invoke the listener and restore the ride.
    assert!(!player.get_entity().has_vehicle());
    drop(login);
    player
        .teleport_world(nether.clone(), CENTER, None, None)
        .await;
    assert!(Arc::ptr_eq(&player.world(), &world));
    assert_mounted(cart.get_entity(), player.get_entity());
    assert!(server.player_data_storage.begin_login(id).is_some());
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_transfer_cannot_remove_a_replacement_session() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let target = CENTER.add_raw(10.0, 0.0, 0.0);
    let transfer = player
        .transfer_with_vehicle(
            super::portal::TeleportTransition::absolute(nether.clone(), target, None, None),
            TeleportCause::Unknown,
            None,
            crate::entity::player::VehicleTransfer::capture(
                &player,
                &world,
                player.get_entity().riding_revision(),
            ),
        )
        .ok_or("Missing source session")?;
    let uuid = player.gameprofile.id;
    let before = player.get_entity().pos.load();
    assert!(world.remove_player(&player, false).await.is_some());
    let (replacement, _replacement_peer) =
        super::vehicle_tests::java_rider_with_uuid(&server, &world, "Rider", uuid)?;
    replacement.get_entity().set_pos(CENTER);
    transfer.await;
    assert!(world.remove_player(&player, false).await.is_none());
    assert!(
        world
            .get_player_by_uuid(uuid)
            .is_some_and(|registered| Arc::ptr_eq(&registered, &replacement))
    );
    assert!(nether.get_player_by_uuid(uuid).is_none());
    assert_eq!(player.get_entity().pos.load(), before);
    assert_eq!(replacement.get_entity().pos.load(), CENTER);
    assert!(nether.pending_mounts.is_empty());
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_arrival_respects_a_dimension_listener_teleport() -> TestResult {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{
        bedrock::client::{CChangeDimension, move_player::CMovePlayer},
        packet::Packet,
    };

    struct Redirect(Vector3<f64>, AtomicBool, Arc<World>);
    impl EventRwHandler<PacketSentEvent> for Redirect {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CChangeDimension::PACKET_ID
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    event
                        .player
                        .teleport_world(self.2.clone(), CENTER, None, None)
                        .await;
                    event.player.request_teleport(self.0, 44.0, 15.0);
                }
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    let (player, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let listener = Arc::new(Redirect(
        CENTER.add_raw(6.0, 0.0, 0.0),
        AtomicBool::new(false),
        server.create_world("end".to_owned(), Dimension::THE_END),
    ));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
    player
        .transfer_with_vehicle(
            super::portal::TeleportTransition::absolute(nether.clone(), CENTER, None, None),
            TeleportCause::Unknown,
            Some(crate::entity::TransferredSeat::capture(
                &Entity::new(nether.clone(), CENTER, &EntityType::MINECART),
                Arc::default(),
            )),
            crate::entity::player::VehicleTransfer::capture(
                &player,
                &world,
                player.get_entity().riding_revision(),
            ),
        )
        .ok_or("Missing source session")?
        .await;
    assert!(listener.1.load(Ordering::Relaxed));
    assert!(Arc::ptr_eq(&player.world(), &nether));
    assert_eq!(player.get_entity().pos.load(), listener.0);
    assert_eq!(player.get_entity().yaw.load(), 44.0);
    assert!(nether.pending_mounts.is_empty());
    let mut order = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) == CChangeDimension::PACKET_ID {
            use pumpkin_protocol::{codec::var_int::VarInt, serial::PacketRead};
            assert_eq!(VarInt::read(&mut &data[..])?.0, 1);
            order.push(None);
        } else if i32::from(id) == CMovePlayer::PACKET_ID
            && let Some(position) =
                super::vehicle_tests::bedrock_exit_position(&data, player.entity_id())?
        {
            order.push(Some(position));
        }
    }
    assert_eq!(order, [None, Some(player.bedrock_pos().to_f32_lossy())]);
    let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    listener.2.level.shutdown().await;
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_command_teleport_detaches_cart_riders_on_both_editions() -> TestResult {
    use crate::command::CommandSender;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (java, mut peer) = java_rider(&server, &world, "JavaRider")?;
    let (bedrock, mut packets) = bedrock_rider(&server, &world, "BedrockRider").await?;
    let source = CommandSender::Console.into_source(&server).with_silent();
    for player in [&java, &bedrock] {
        let original = Entity::new(world.clone(), CENTER, &EntityType::MINECART);
        let loaded = load_saved_vehicle(&world, &original)?;
        let [cart] = loaded.as_slice() else {
            return Err("Missing source minecart".into());
        };
        assert!(
            cart.get_entity()
                .add_passenger_forced(cart.clone(), player.clone())
        );
        let seated = player.get_entity().pos.load();
        let generation = player.teleport_id_count.load(Ordering::Acquire);
        let command = format!("rotate {} 45 10", player.gameprofile.name);
        server
            .command_dispatcher
            .load()
            .execute_input(&command, &source)
            .map_err(|error| error.message.get_text())?;
        assert_mounted(cart.get_entity(), player.get_entity());
        assert_eq!(player.get_entity().pos.load(), seated);
        assert_eq!(player.get_entity().yaw.load(), 45.0);
        assert_eq!(player.get_entity().pitch.load(), 10.0);
        assert_eq!(player.teleport_id_count.load(Ordering::Acquire), generation);
        if player.client.java().is_some() {
            use pumpkin_protocol::java::{
                client::play::CPlayerRotation, packet_decoder::TCPNetworkDecoder,
            };
            let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(&mut peer));
            let packet = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let packet = decoder.get_raw_packet().await?;
                    if packet.id == CPlayerRotation::to_id(CURRENT_MC_VERSION) {
                        return Ok::<_, Box<dyn std::error::Error>>(packet);
                    }
                }
            })
            .await??;
            let mut data = packet.payload.as_ref();
            assert_eq!(data.get_f32_be()?, 45.0);
            assert!(!data.get_bool()?);
            assert_eq!(data.get_f32_be()?, 10.0);
            assert!(!data.get_bool()?);
        } else {
            assert_bedrock_cart_rotation(
                &mut packets,
                player.entity_id(),
                cart.get_entity().entity_id,
            )?;
        }
        let command = format!(
            "tp {} {} {} {}",
            player.gameprofile.name, seated.x, seated.y, seated.z
        );
        let _ = server
            .command_dispatcher
            .load()
            .execute_input(&command, &source)
            .map_err(|error| error.message.get_text())?;
        assert_eq!(player.get_entity().pos.load(), seated);
        assert!(!player.get_entity().has_vehicle());
        assert!(!cart.get_entity().has_passenger(player.entity_id()));
    }
    let client = bedrock.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

fn assert_bedrock_cart_rotation(packets: &mut BedrockQueue, rider: i32, cart: i32) -> TestResult {
    use pumpkin_protocol::{
        bedrock::client::move_player::CMovePlayer, codec::var_ulong::VarULong, packet::Packet,
        serial::PacketRead,
    };
    let mut count = 0;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        let mut payload = &data[..];
        if i32::from(id) != CMovePlayer::PACKET_ID
            || VarULong::read(&mut payload)?.0 != rider as u64
        {
            continue;
        }
        let _position = Vector3::<f32>::read(&mut payload)?;
        let pitch = f32::read(&mut payload)?;
        let yaw = f32::read(&mut payload)?;
        let head = f32::read(&mut payload)?;
        if u8::read(&mut payload)? == CMovePlayer::MODE_ROTATION {
            let _on_ground = bool::read(&mut payload)?;
            assert_eq!((pitch, yaw, head), (10.0, 45.0, 45.0));
            assert_eq!(VarULong::read(&mut payload)?.0, cart as u64);
            count += 1;
        }
    }
    assert_eq!(count, 1, "expected exactly one Bedrock rotation");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_rotation_preserves_accepted_crossings() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let entity = boat.get_entity();
    let movement = Vector3::new(0.25, 0.0, 0.0);
    entity.record_vehicle_movement(CENTER - movement, movement, movement);
    let reach = entity.vehicle_block_effect_reach();
    assert!(reach > 0.0);
    let source = crate::command::CommandSender::Console
        .into_source(&server)
        .with_silent();
    let _ = server
        .command_dispatcher
        .load()
        .execute_input(&format!("rotate {} 45 10", entity.entity_uuid), &source)
        .map_err(|error| error.message.get_text())?;
    assert_eq!(entity.yaw.load(), 45.0);
    assert_eq!(entity.vehicle_block_effect_reach(), reach);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_rotation_reaches_stationary_observers() -> TestResult {
    check_rotation_observers(CURRENT_MC_VERSION).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_rotation_from_legacy_rider_reaches_stationary_observers() -> TestResult {
    check_rotation_observers(pumpkin_util::version::JavaMinecraftVersion::V_1_21).await
}

fn veto_legacy_rotation(server: &Arc<Server>) -> Arc<AtomicBool> {
    use crate::plugin::player::player_teleport::PlayerTeleportEvent;
    struct Veto(Arc<AtomicBool>);
    impl EventRwHandler<PlayerTeleportEvent> for Veto {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(!self.0.swap(true, Ordering::Relaxed));
                event.cancelled = true;
            })
        }
    }
    let ran = Arc::new(AtomicBool::new(false));
    server
        .plugin_manager
        .register_blocking::<PlayerTeleportEvent, _>(
            Arc::new(Veto(ran.clone())),
            EventPriority::Normal,
            None,
        );
    ran
}

async fn check_rotation_observers(
    version: pumpkin_util::version::JavaMinecraftVersion,
) -> TestResult {
    use pumpkin_protocol::java::{
        client::play::{CHeadRot, CKeepAlive, CUpdateEntityRot},
        packet_decoder::TCPNetworkDecoder,
    };
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (java, peer) = java_rider(&server, &world, "Observer")?;
    let (bedrock, mut packets) = bedrock_rider(&server, &world, "Watcher").await?;
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), player.clone())
    );
    world
        .entity_tracker
        .add_entity(&(player.clone() as Arc<dyn EntityBase>), &world);
    let tracked = world
        .entity_tracker
        .get_tracked_entity(player.entity_id())
        .ok_or("Missing rider")?;
    for viewer in [&java, &bedrock] {
        tracked.add_pairing(viewer);
        assert!(tracked.is_seen_by(&viewer.gameprofile.id));
    }
    player
        .client
        .java()
        .ok_or("Missing rider client")?
        .version
        .store(version);
    while packets.try_recv().is_ok() {}
    player.force_set_rotation(45.0, 10.0);
    if version != CURRENT_MC_VERSION {
        let veto = veto_legacy_rotation(&server);
        player.force_set_rotation(90.0, 15.0);
        assert!(veto.load(Ordering::Relaxed));
        assert_eq!(player.get_entity().yaw.load(), 45.0);
    }
    world.entity_tracker.update_all(&world);
    assert_bedrock_cart_rotation(
        &mut packets,
        player.entity_id(),
        boat.get_entity().entity_id,
    )?;
    assert!(
        java.client
            .java()
            .ok_or("Missing viewer client")?
            .try_send_packet(&CKeepAlive::new(73))
    );
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut rotations = Vec::new();
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut data = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                assert_eq!(rotations, [32, 7, 32]);
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            if packet.id == CUpdateEntityRot::to_id(CURRENT_MC_VERSION)
                && data.get_var_int()?.0 == player.entity_id()
            {
                let _on_ground = data.get_bool()?;
                rotations.extend([data.get_u8()?, data.get_u8()?]);
            } else if packet.id == CHeadRot::to_id(CURRENT_MC_VERSION)
                && data.get_var_int()?.0 == player.entity_id()
                && !rotations.is_empty()
            {
                rotations.push(data.get_u8()?);
            }
        }
    })
    .await??;
    let client = bedrock.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_rotation_rechecks_after_bedrock_callbacks() -> TestResult {
    use pumpkin_protocol::{bedrock::client::move_player::CMovePlayer, packet::Packet};
    struct Redirect(AtomicBool);
    impl EventRwHandler<PacketSentEvent> for Redirect {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CMovePlayer::PACKET_ID
                    && !self.0.swap(true, Ordering::Relaxed)
                {
                    event.player.force_set_rotation(45.0, 10.0);
                }
            })
        }
    }
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), player.clone())
    );
    while packets.try_recv().is_ok() {}
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(
            Arc::new(Redirect(AtomicBool::new(false))),
            EventPriority::Normal,
            None,
        );
    player.force_set_rotation(90.0, 0.0);
    assert_bedrock_cart_rotation(
        &mut packets,
        player.entity_id(),
        boat.get_entity().entity_id,
    )?;
    while let Ok(packet) = packets.try_recv() {
        assert!(
            crate::net::bedrock::split_raw_packet(&packet.data)
                .is_none_or(|(id, _)| i32::from(id) != CMovePlayer::PACKET_ID)
        );
    }
    let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_vehicle_belongs_to_the_only_player_in_the_tree() -> TestResult {
    fn attachment(player: &crate::entity::player::Player) -> Option<uuid::Uuid> {
        let mut saved = pumpkin_nbt::compound::NbtCompound::new();
        player.write_custom_nbt(&mut saved);
        saved
            .get_compound("RootVehicle")
            .and_then(|root| root.get_uuid("Attach"))
    }

    for nested in [false, true] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        activate_origin_chunk(&world);
        let (first, _peer) = java_rider(&server, &world, "First")?;
        let (last, _packets) = bedrock_rider(&server, &world, "Last").await?;
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), first.clone())
        );
        let seat: Arc<dyn EntityBase> = if nested {
            super::vehicle_tests::mount_pig(&world, &boat)
        } else {
            boat.clone()
        };
        assert!(
            seat.get_entity()
                .add_passenger_forced(seat.clone(), last.clone())
        );
        assert_eq!(attachment(&first), None);
        assert_eq!(attachment(&last), None);

        first.remove().await;
        assert_eq!(attachment(&first), None);
        let immediate = Some(seat.get_entity().entity_uuid);
        assert_eq!(attachment(&last), immediate);
        last.remove().await;
        assert_eq!(attachment(&last), immediate);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_vehicle_interaction_uses_live_reach_and_target_block() -> TestResult {
    use crate::entity::attributes::{Modifier, ModifierOperation};
    use pumpkin_data::attributes::Attributes;
    use pumpkin_util::GameMode;

    use crate::plugin::player::player_interact_entity_event::PlayerInteractEntityEvent;
    struct Redirect(Arc<BoatEntity>);
    impl EventRwHandler<PlayerInteractEntityEvent> for Redirect {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEntityEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.target = self.0.clone();
            })
        }
    }

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    player.get_entity().set_pos(CENTER);
    let eye = player.eye_position();
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        eye,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(boat.clone());
    let hull = boat.get_entity();
    let half_width = eye.x - hull.bounding_box.load().min.x;
    let place = |distance| hull.set_pos(eye.add_raw(distance + half_width, 0.0, 0.0));
    player
        .living_entity
        .update_attribute(&Attributes::ENTITY_INTERACTION_RANGE, |instance| {
            instance.base_value = 2.5;
            instance.add_or_replace_modifier(Modifier {
                id: "test:reach".to_owned(),
                amount: 0.5,
                operation: ModifierOperation::MultiplyTotal,
            });
        });
    place(6.75);
    assert!(!player.can_use_entity(boat.as_ref()));
    place(6.74);
    assert!(player.can_use_entity(boat.as_ref()));
    assert!(!player.can_interact_with_entity(boat.as_ref(), 1.0));
    // A plugin can replace a nearer interaction with this same in-range boat.
    player.set_client_loaded(true);
    let near = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        eye,
        &EntityType::OAK_BOAT,
    )));
    world.spawn_entity(near.clone());
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEntityEvent, _>(
            Arc::new(Redirect(boat.clone())),
            EventPriority::Normal,
            None,
        );
    player
        .client
        .java()
        .ok_or("missing Java client")?
        .handle_interact(
            &player,
            &pumpkin_protocol::java::server::play::SInteract {
                entity_id: near.get_entity().entity_id.into(),
                r#type: 2.into(),
                target_position: Some(Vector3::default()),
                hand: Some(0.into()),
                sneaking: false,
            },
            &server,
            &mut crate::world::PacketRegions::default(),
        );
    assert!(hull.has_passenger(player.entity_id()));
    assert!(player.get_entity().stop_riding());
    player.get_entity().set_pos(CENTER);
    player
        .get_entity()
        .riding_cooldown
        .store(0, Ordering::Relaxed);

    assert!(player.set_gamemode(GameMode::Creative));
    place(9.75);
    assert!(!player.can_use_entity(boat.as_ref()));
    place(9.74);
    assert!(player.can_use_entity(boat.as_ref()));
    world
        .worldborder
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .set_diameter(&world, 3.0, None);
    hull.set_pos(Vector3::new(-1.2, eye.y, 0.5));
    assert!(!hull.mount_vehicle_by_interaction(&player, || true));
    hull.set_pos(Vector3::new(1.8, eye.y, 0.5));
    assert!(hull.mount_vehicle_by_interaction(&player, || true));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn passenger_look_moves_the_chunk_view_with_the_second_seat() -> TestResult {
    use crate::entity::player::{ClientMove, ClientMoveOutcome};
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let (driver, _driver_peer) = java_rider(&server, &world, "Driver")?;
    let (java, _peer) = java_rider(&server, &world, "Java")?;
    let (bedrock, _packets) = bedrock_rider(&server, &world, "Bedrock").await?;
    let boat = mounted_java_boat(&world, &driver, CENTER);
    for rider in [&java, &bedrock] {
        boat.get_entity()
            .add_passenger_silently(boat.clone(), rider.clone());
        assert_mounted(boat.get_entity(), rider.get_entity());
        boat.get_entity().set_pos(Vector3::new(35.5, CENTER.y, 4.5));
        crate::entity::position_rider(boat.as_ref(), rider.as_ref());
        let seat = rider.get_entity().pos.load();
        let movement = ClientMove {
            position: Some(CENTER),
            yaw: Some(33.0),
            pitch: None,
            head_yaw: None,
            on_ground: false,
            horizontal_collision: false,
        };
        assert_eq!(
            rider.apply_client_move(&server, movement),
            ClientMoveOutcome::Applied
        );
        assert_eq!(rider.get_entity().pos.load(), seat);
        assert_eq!(rider.watched_section.load().center, Vector2::new(2, 0));
        boat.get_entity()
            .remove_passenger_on_disconnect(rider.entity_id());
    }
    if let Some(client) = bedrock.client.bedrock() {
        client.clear_player();
        client.close().await;
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_boat_paddles_sound_on_both_threshold_endpoints() -> TestResult {
    #[derive(Default)]
    struct Strokes(Mutex<Vec<i32>>);
    impl EventRwHandler<PacketSentEvent> for Strokes {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                let mut payload = event.payload.as_ref();
                if event.packet_id == CSoundEffect::to_id(CURRENT_MC_VERSION)
                    && payload
                        .get_var_int()
                        .is_ok_and(|id| id.0 == Sound::EntityBoatPaddleWater as i32 + 1)
                    && payload.get_var_int().is_ok()
                    && let Ok(x) = payload.get_i32_be()
                {
                    self.0
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(x);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::WATER.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let client = player.client.java().ok_or("Missing Java client")?;
    client.set_player(player.clone());
    let boat = mounted_java_boat(&world, &player, CENTER);
    boat.get_entity().set_rotation(0.0, 0.0);
    let strokes = Arc::new(Strokes::default());
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(strokes.clone(), EventPriority::Normal, None);
    boat.set_paddles(true, true);
    for count in [0, 2, 4, 4] {
        boat.tick(boat.as_ref(), &server);
        java_writer_fence(client).await?;
        assert_eq!(
            strokes
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            count
        );
    }
    let center = (CENTER.x * 8.0) as i32;
    assert_eq!(
        *strokes.0.lock().unwrap_or_else(PoisonError::into_inner),
        [center + 8, center - 8, center + 8, center - 8]
    );
    client.clear_player();
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispensed_vehicle_rechecks_the_destination_before_debit() -> TestResult {
    use crate::{
        block::{
            BlockBehaviour, OnScheduledTickArgs, blocks::redstone::dispenser::DispenserBlock,
            entities::dispenser::DispenserBlockEntity,
        },
        plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
    };
    use pumpkin_data::{
        block_properties::{DispenserLikeProperties, Facing},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::inventory::Inventory;
    use pumpkin_util::math::position::BlockPos;

    struct ReplaceTarget(Arc<ChunkData>, AtomicBool);
    impl EventRwHandler<EntitySpawnEvent> for ReplaceTarget {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0
                    .set_block_absolute_y(8, 65, 8, Block::STONE.default_state.id);
                self.1.store(true, Ordering::Relaxed);
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let position = BlockPos::new(8, 65, 9);
    let mut props = DispenserLikeProperties::default(&Block::DISPENSER);
    props.facing = Facing::North;
    chunk.set_block_absolute_y(8, 65, 9, props.to_state_id(&Block::DISPENSER));
    let dispenser = Arc::new(DispenserBlockEntity::new(position));
    world.add_block_entity(dispenser.clone());
    // A component can request minecart placement for a non-cart. The rail
    // remains valid, but the only eligible behavior is the item fallback.
    chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
    let mut stone = ItemStack::new(2, &Item::STONE);
    stone.set_data_component(pumpkin_data::data_component_impl::DispenseBehaviorImpl {
        behavior: "minecraft:minecart".into(),
    });
    dispenser.set_stack(0, stone);
    DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
        state_id: world.get_block_state_id(&position),
        world: &world,
        block: &Block::DISPENSER,
        position: &position,
    });
    assert_eq!(dispenser.get_stack(0).item_count, 1);
    let dropped = world
        .entities
        .load()
        .first()
        .cloned()
        .ok_or("missing ejected stone")?;
    assert_eq!(dropped.get_entity().entity_type, &EntityType::ITEM);
    world.remove_entity(dropped.as_ref());
    let listener = Arc::new(ReplaceTarget(chunk.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(listener.clone(), EventPriority::Normal, None);
    for (item, target) in [
        (&Item::OAK_BOAT, &Block::WATER),
        (&Item::MINECART, &Block::RAIL),
    ] {
        chunk.set_block_absolute_y(8, 65, 8, target.default_state.id);
        let stack = ItemStack::new(1, item);
        let uid = stack.uid;
        dispenser.set_stack(0, stack);
        DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
            state_id: world.get_block_state_id(&position),
            world: &world,
            block: &Block::DISPENSER,
            position: &position,
        });
        assert!(listener.1.swap(false, Ordering::Relaxed));
        assert_eq!(dispenser.get_stack(0).uid, uid);
        assert_eq!(dispenser.get_stack(0).item_count, 1);
        assert!(world.entities.load().is_empty());
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn embedded_vehicle_restores_only_the_saved_graph() -> TestResult {
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    for duplicate in [false, true] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        activate_origin_chunk(&world);
        let (rider, _peer) = java_rider(&server, &world, "Rider")?;
        let boat = Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT);
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let mut root = NbtCompound::new();
        boat.write_nbt(&mut root);
        let mut child = NbtCompound::new();
        pig.write_nbt(&mut child);
        root.put_list("Passengers", vec![NbtTag::Compound(child)]);
        let mut vehicle = NbtCompound::new();
        vehicle.put_uuid("Attach", pig.get_entity().entity_uuid);
        vehicle.put_compound("Entity", root);
        let mut record = NbtCompound::new();
        record.put_compound("RootVehicle", vehicle);
        rider.read_custom_nbt(&record);
        if duplicate {
            world.spawn_entity(pig.clone());
            let existing: Arc<dyn EntityBase> = pig.clone();
            rider.try_restore_vehicle(&existing);
            assert!(!rider.get_entity().has_vehicle());
        }
        rider.restore_embedded_vehicle();
        rider.restore_embedded_vehicle();
        if duplicate {
            assert!(!rider.get_entity().has_vehicle());
            assert_eq!(world.entities.load().len(), 1);
            assert!(!pig.get_entity().is_removed());
            assert!(!pig.get_entity().has_vehicle());
        } else {
            assert_eq!(world.entities.load().len(), 2);
            let carrier = rider
                .get_entity()
                .get_vehicle()
                .ok_or("missing saved pig")?;
            assert_eq!(
                carrier.get_entity().entity_uuid,
                pig.get_entity().entity_uuid
            );
            let root = rider
                .get_entity()
                .get_root_vehicle()
                .ok_or("missing saved boat")?;
            assert_eq!(root.get_entity().entity_uuid, boat.entity_uuid);
        }
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_vehicle_busy_chest_and_retired_inventory_handle() -> TestResult {
    use crate::data::player_server::ServerPlayerData;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (owner, _peer) = java_rider(&server, &world, "Owner")?;
    let id = owner.gameprofile.id;
    let disk = ServerPlayerData::new(
        directory.path().join("players"),
        std::time::Duration::from_secs(60),
        true,
    );
    let login = disk.begin_login(id).ok_or("missing login reservation")?;
    assert!(disk.begin_login(id).is_none());
    drop(login);
    assert!(disk.begin_login(id).is_some());
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), owner.clone())
    );
    let inventory = boat.get_container_inventory().ok_or("missing chest")?;
    inventory.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    disk.extract_data_and_save_player(&owner)?;
    let online = disk.load_data(&id)?.ok_or("missing online save")?;
    assert!(
        online
            .get_compound("RootVehicle")
            .is_some_and(|root| root.get_compound("Entity").is_none())
    );
    assert!(inventory.update_stack(0, &mut |_| {
        disk.extract_data_and_save_player(&owner).expect("save");
        true
    }));
    let busy = disk.load_data(&id)?.ok_or("missing busy save")?;
    assert!(
        busy.get_compound("RootVehicle")
            .is_some_and(|root| root.get_compound("Entity").is_none())
    );
    owner.remove().await;
    disk.handle_player_leave(&owner)?;
    // A transaction with an existing handle must keep the original chest.
    assert!(!boat.get_entity().is_removed());
    let diamond = inventory.remove_stack(0);
    assert_eq!(diamond.item, &Item::DIAMOND);
    inventory.set_stack(0, diamond);
    assert!(
        disk.load_data(&id)?
            .ok_or("missing shared save")?
            .get_compound("RootVehicle")
            .is_none()
    );
    drop(inventory);
    let (next, _next_peer) = java_rider(&server, &world, "Next")?;
    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), next.clone())
    );
    let next_id = next.gameprofile.id;
    next.remove().await;
    disk.handle_player_leave(&next)?;
    assert!(boat.get_entity().is_removed());
    assert!(boat.get_container_inventory().is_none());
    assert!(
        disk.load_data(&id)?
            .ok_or("missing owner")?
            .get_compound("RootVehicle")
            .is_none()
    );
    let saved = disk.load_data(&next_id)?.ok_or("missing player")?;
    let cargo = saved
        .get_compound("RootVehicle")
        .and_then(|root| root.get_compound("Entity"))
        .and_then(|entity| entity.get_list("Items"))
        .ok_or("missing cargo")?;
    assert_eq!(cargo.len(), 1);
    assert_eq!(
        cargo[0]
            .extract_compound()
            .and_then(|item| item.get_string("id")),
        Some("minecraft:diamond")
    );
    world.level.shutdown().await;
    Ok(())
}

struct SaveWitness {
    entity: Entity,
    serialized: AtomicBool,
}

impl EntityBase for SaveWitness {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn write_custom_nbt(&self, _: &mut pumpkin_nbt::compound::NbtCompound) {
        self.serialized.store(true, Ordering::Release);
    }
}

impl SaveWitness {
    fn outside_origin(world: &Arc<World>) -> Arc<Self> {
        let witness = Arc::new(Self {
            entity: Entity::new(
                world.clone(),
                CENTER.add_raw(32.0, 0.0, 0.0),
                &EntityType::OAK_BOAT,
            ),
            serialized: AtomicBool::new(false),
        });
        world.spawn_entity_non_save(witness.clone());
        witness
    }

    async fn wait_for_capture(&self, mut save: std::pin::Pin<&mut impl Future>) {
        // Serialization distinguishes the first capture from earlier awaits
        // such as writing forced-chunk tickets.
        std::future::poll_fn(|cx| {
            assert!(save.as_mut().poll(cx).is_pending());
            if self.serialized.load(Ordering::Acquire) {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
    }
}

#[tokio::test]
async fn full_save_retries_a_completed_hopper_transfer() -> TestResult {
    use crate::entity::{
        ai::test_support::world as test_world,
        vehicle::minecart::{AbstractMinecart, MinecartType},
    };
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let hopper = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Hopper,
    ));
    let chunk = world
        .level
        .get_entity_chunk(hopper.get_entity().chunk_pos.load())
        .await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    world.spawn_entity_non_save(hopper.clone());
    let witness = SaveWitness::outside_origin(&world);
    let cargo = hopper.container().ok_or("missing hopper")?;
    let transfer = cargo.begin_transfer().ok_or("retired hopper")?;
    transfer.claim(&world, CENTER);
    let mut save = std::pin::pin!(world.save_for_shutdown());
    witness.wait_for_capture(save.as_mut()).await;
    cargo.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    drop(transfer);
    save.await?;
    let records = chunk
        .data
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(records.len(), 1);
    let restored = AbstractMinecart::new(world.clone(), CENTER, MinecartType::Hopper);
    let contents = restored.container().ok_or("missing restored inventory")?;
    contents.read_nbt(&records[0]);
    assert_eq!(contents.get_stack(0).item, &Item::DIAMOND);
    assert_eq!(contents.get_stack(0).item_count, 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn shutdown_retries_busy_vehicle_chunk_before_closing() -> TestResult {
    use crate::entity::ai::test_support::world as test_world;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use std::{future::poll_fn, task::Poll};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    let pos = boat.get_entity().chunk_pos.load();
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    world.spawn_entity_non_save(boat.clone());
    let witness = Arc::new(SaveWitness {
        entity: Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT),
        serialized: AtomicBool::new(false),
    });
    world.spawn_entity_non_save(witness.clone());
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    cargo.set_stack(0, ItemStack::new(3, &Item::DIAMOND));

    // Hold the slot during the first snapshot, never across an await. The
    // second boat proves that the chunk was visited before we release it.
    let mut shutdown = std::pin::pin!(world.shutdown());
    poll_fn(|cx| {
        if witness.serialized.load(Ordering::Acquire) {
            return shutdown.as_mut().poll(cx);
        }
        let mut result = Poll::Pending;
        assert!(cargo.update_stack(0, &mut |_| {
            result = shutdown.as_mut().poll(cx);
            true
        }));
        result
    })
    .await?;
    assert!(witness.serialized.load(Ordering::Acquire));

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    assert_eq!(loaded.len(), 2);
    assert!(
        loaded
            .iter()
            .any(|entity| entity.get_entity().entity_uuid == witness.entity.entity_uuid)
    );
    let chest = loaded
        .iter()
        .find(|entity| entity.get_entity().entity_uuid == boat.get_entity().entity_uuid)
        .and_then(|entity| entity.get_container_inventory())
        .ok_or("missing restored cargo")?;
    assert_eq!(chest.get_stack(0).item, &Item::DIAMOND);
    assert_eq!(chest.get_stack(0).item_count, 3);
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn busy_vehicle_chunk_retries_without_losing_cargo() -> TestResult {
    use crate::entity::ai::test_support::world as test_world;
    use futures::FutureExt;
    use pumpkin_data::{item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    let hull = boat.get_entity();
    let pos = hull.chunk_pos.load();
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    world.spawn_entity_non_save(boat.clone());
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    cargo.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
    assert!(cargo.update_stack(0, &mut |_| {
        // With the chunk cached, an unload need not touch disk or wait for our slot.
        assert!(
            world
                .remove_entities_in_chunks([pos])
                .now_or_never()
                .is_some()
        );
        assert!(!hull.is_removed());
        assert!(world.get_entity_by_id(hull.entity_id).is_some());
        assert!(chunk.live.load(Ordering::Acquire));
        true
    }));
    // A transfer can retain a handle between the debit and credit.
    world.remove_entities_in_chunks([pos]).await;
    assert!(!hull.is_removed());
    drop(cargo);
    let retry = world.entity_chunks_to_clean();
    assert!(retry.contains(&pos));
    world.remove_entities_in_chunks(retry).await;
    assert!(hull.is_removed());
    assert!(boat.get_container_inventory().is_none());
    world.level.clean_entity_chunks([pos]);
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    let [restored] = loaded.as_slice() else {
        return Err("expected exactly one chest boat".into());
    };
    assert_eq!(restored.get_entity().entity_uuid, hull.entity_uuid);
    let chest = restored
        .get_container_inventory()
        .ok_or("missing restored cargo")?;
    assert_eq!(chest.get_stack(0).item, &Item::DIAMOND);
    assert_eq!(chest.get_stack(0).item_count, 3);
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_vehicle_handoff_keeps_new_riders_and_chest_changes_in_the_world() -> TestResult {
    use crate::data::player_server::ServerPlayerData;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    for board in [true, false] {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        activate_origin_chunk(&world);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let (other, _watcher) = bedrock_rider(&server, &world, "Other").await?;
        let disk = ServerPlayerData::new(
            directory.path().join("players"),
            std::time::Duration::from_secs(60),
            true,
        );
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_CHEST_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        let id = owner.gameprofile.id;
        let departure = disk.begin_departure(id).ok_or("already departing")?;
        owner.remove().await;
        assert!(disk.is_departing(id));
        assert!(disk.begin_departure(id).is_none());
        // A stale save-all snapshot must not publish the departed session.
        disk.extract_data_and_save_player(&owner)?;
        assert!(disk.load_data(&id)?.is_none());
        // The player has frozen the old tree. Change only one invariant
        // before the writer tries to retire that tree.
        if board {
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), other.clone())
            );
        } else {
            boat.get_container_inventory()
                .ok_or("missing chest")?
                .set_stack(0, ItemStack::new(1, &Item::STICK));
        }
        disk.handle_player_leave(&owner)?;
        drop(departure);
        assert!(!disk.is_departing(id));
        assert!(!boat.get_entity().is_removed());
        assert_eq!(other.get_entity().has_vehicle(), board);
        if !board {
            let inventory = boat
                .get_container_inventory()
                .ok_or("retired changed chest")?;
            assert_eq!(inventory.get_stack(0).item.id, Item::STICK.id);
        }
        let saved = disk.load_data(&id)?.ok_or("missing player")?;
        assert!(saved.get_compound("RootVehicle").is_none());
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_vehicle_handoff_keeps_replacement_passenger_with_same_uuid() -> TestResult {
    use crate::data::player_server::ServerPlayerData;
    use pumpkin_data::{item::Item, item_stack::ItemStack};

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (owner, _peer) = java_rider(&server, &world, "Owner")?;
    let disk = ServerPlayerData::new(
        directory.path().join("players"),
        std::time::Duration::from_secs(60),
        true,
    );
    let root: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(root.clone()));
    let id = uuid::Uuid::new_v4();
    let mount_chest = || {
        let chest = Arc::new(BoatEntity::new(Entity::from_uuid(
            id,
            world.clone(),
            CENTER,
            &EntityType::OAK_CHEST_BOAT,
        )));
        assert!(world.spawn_entity(chest.clone()));
        assert!(
            root.get_entity()
                .add_passenger_forced(root.clone(), chest.clone())
        );
        chest
    };
    let original = mount_chest();
    assert!(
        root.get_entity()
            .add_passenger_forced(root.clone(), owner.clone())
    );
    owner.remove().await;
    // The old instance and its empty inventory still match the frozen NBT.
    // The current passenger has the same UUID but owns new cargo.
    world.unload_player_vehicle(original.as_ref());
    let replacement = mount_chest();
    replacement
        .get_container_inventory()
        .ok_or("missing replacement chest")?
        .set_stack(0, ItemStack::new(1, &Item::DIAMOND));

    disk.handle_player_leave(&owner)?;
    assert!(!root.get_entity().is_removed());
    assert!(!replacement.get_entity().is_removed());
    assert_mounted(root.get_entity(), replacement.get_entity());
    assert_eq!(
        replacement
            .get_container_inventory()
            .ok_or("retired replacement chest")?
            .get_stack(0)
            .item
            .id,
        Item::DIAMOND.id
    );
    assert!(
        disk.load_data(&owner.gameprofile.id)?
            .ok_or("missing player")?
            .get_compound("RootVehicle")
            .is_none()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn saved_vehicle_rejected_group_preserves_live_removal_flags() -> TestResult {
    use crate::entity::RemovalReason;

    let directory = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let root: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(root.clone()));
    let child = super::vehicle_tests::mount_pig(&world, &root);
    let entity = child.get_entity();
    let impostor: Arc<dyn EntityBase> = PigEntity::new(Entity::from_uuid_with_id(
        entity.entity_id,
        entity.entity_uuid,
        world.clone(),
        CENTER,
        &EntityType::PIG,
    ));
    assert!(!world.claim_vehicle_removal(&[root.clone(), impostor.clone()]));
    assert!(!root.get_entity().is_removed());
    assert!(!impostor.get_entity().is_removed());
    assert!(world.claim_removal(child.as_ref(), RemovalReason::Discarded));
    assert!(!world.claim_vehicle_removal(&[root.clone(), child.clone()]));
    assert!(!root.get_entity().is_removed());
    assert!(entity.removal_reason.load() == Some(RemovalReason::Discarded));
    world.finish_removal(child.as_ref(), RemovalReason::Discarded);
    assert!(!root.get_entity().has_passengers());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_vehicle_tree_moves_to_player_storage_only_after_commit() -> TestResult {
    use crate::data::player_server::ServerPlayerData;
    use std::time::Duration;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (player, _peer) = java_rider(&server, &world, "Owner")?;
    let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let pig = super::vehicle_tests::mount_pig(&world, &boat);
    assert!(
        pig.get_entity()
            .add_passenger_forced(pig.clone(), player.clone())
    );
    let disk = ServerPlayerData::new(
        directory.path().join("players"),
        Duration::from_secs(60),
        true,
    );
    let tree = crate::entity::PassengerTree::capture(boat.clone());
    assert!(!tree.saved_by_player());
    disk.extract_data_and_save_player(&player)?;
    let online = disk
        .load_data(&player.gameprofile.id)?
        .ok_or("missing autosave")?;
    let attachment = online
        .get_compound("RootVehicle")
        .ok_or("missing attachment")?;
    assert_eq!(
        attachment.get_uuid("Attach"),
        Some(pig.get_entity().entity_uuid)
    );
    assert!(tree.matches(attachment.get_compound("Entity").ok_or("missing tree")?));
    assert!(tree.saved_by_player());
    let (other, _other_peer) = java_rider(&server, &world, "Other")?;
    assert!(
        boat.get_entity()
            .add_passenger_forced(boat.clone(), other.clone())
    );
    assert!(!tree.saved_by_player());
    other.remove().await;
    player.remove().await;
    assert!(!boat.get_entity().is_removed());
    disk.handle_player_leave(&player)?;
    assert!(boat.get_entity().is_removed());
    assert!(pig.get_entity().is_removed());
    let saved = disk
        .load_data(&player.gameprofile.id)?
        .ok_or("missing player")?;
    let vehicle = saved.get_compound("RootVehicle").ok_or("missing root")?;
    assert_eq!(
        vehicle.get_uuid("Attach"),
        Some(pig.get_entity().entity_uuid)
    );
    assert!(tree.matches(vehicle.get_compound("Entity").ok_or("missing graph")?));
    let (rejoined, _peer) = java_rider(&server, &world, "Owner")?;
    rejoined.read_custom_nbt(&saved);

    rejoined.restore_embedded_vehicle();
    let restored = rejoined
        .get_entity()
        .get_root_vehicle()
        .ok_or("lost root")?;
    assert!(
        crate::entity::PassengerTree::capture(restored.clone())
            .matches(vehicle.get_compound("Entity").unwrap())
    );
    assert_eq!(world.entities.load().len(), 2);
    assert_eq!(
        rejoined
            .get_entity()
            .get_root_vehicle()
            .ok_or("lost boat")?
            .get_entity()
            .entity_uuid,
        boat.get_entity().entity_uuid
    );
    rejoined.remove().await;
    let disabled = ServerPlayerData::new(
        directory.path().join("disabled"),
        Duration::from_secs(60),
        false,
    );
    disabled.handle_player_leave(&rejoined)?;
    assert!(!restored.get_entity().is_removed());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_ridden_camel_waits_for_the_standing_transition() -> TestResult {
    use crate::entity::{mob::Mob, passive::camel::CamelEntity};
    use pumpkin_protocol::java::server::play::SPlayerInput;
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (driver, _packets) = bedrock_rider(&server, &world, "Driver").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let camel = CamelEntity::new(Entity::new(world.clone(), CENTER, &EntityType::CAMEL));
    camel.mob_entity.read_legacy_saddle(true);
    world.spawn_entity(camel.clone());
    let mount = camel.get_entity();
    mount.add_passenger_silently(camel.clone(), driver.clone());
    world.level_time.lock().unwrap().world_age = 100;
    camel.sit_down();
    world.level_time.lock().unwrap().world_age = 200;
    client.handle_player_auth_input(
        &driver,
        vehicle_prediction_input(camel.as_ref(), 1, Some(InputData::Up)),
        &server,
    );
    assert_eq!(
        camel.ridden_input(&driver, SPlayerInput::FORWARD),
        Some(Vector3::default())
    );
    camel.tick(camel.as_ref(), &server);
    assert!(!camel.is_camel_sitting() && camel.is_in_pose_transition());
    assert_eq!(mount.pos.load().z, CENTER.z);
    assert_eq!(
        camel.ridden_input(&driver, SPlayerInput::FORWARD),
        Some(Vector3::default())
    );
    world.level_time.lock().unwrap().world_age = 300;
    assert_eq!(
        camel.ridden_input(&driver, SPlayerInput::FORWARD),
        Some(Vector3::new(0.0, 0.0, 1.0))
    );
    world.level.shutdown().await;
    Ok(())
}

fn check_pending_landing_jump(
    driver: &crate::entity::player::Player,
    mount: &Entity,
    send: &impl Fn(u64, InputData),
) {
    use std::sync::atomic::Ordering::Relaxed;
    send(30, InputData::JumpCurrentRaw);
    send(31, InputData::JumpReleasedRaw);
    mount.on_ground.store(false, Relaxed);
    for tick in 32..=38 {
        driver.tick_counter.fetch_add(1, Relaxed);
        send(tick, InputData::JumpReleasedRaw);
        assert_eq!(driver.horse_jump_scale(mount), None);
    }
    mount.on_ground.store(true, Relaxed);
    assert_eq!(driver.horse_jump_scale(mount), Some(0.4));
    assert_eq!(driver.horse_jump_scale(mount), None);
    send(39, InputData::JumpCurrentRaw);
    send(40, InputData::JumpReleasedRaw);
    driver.tick_counter.fetch_add(6, Relaxed);
    assert_eq!(driver.horse_jump_scale(mount), None);
}

fn consume_jump_during_input(server: &Server) -> Arc<AtomicBool> {
    use crate::plugin::player::player_input::PlayerInputEvent;
    struct Consume(Arc<AtomicBool>);
    impl EventRwHandler<PlayerInputEvent> for Consume {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInputEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.swap(false, Ordering::Relaxed) {
                    assert_eq!(event.player.take_mount_jump(), Some(0));
                }
            })
        }
    }
    let active = Arc::new(AtomicBool::new(true));
    server
        .plugin_manager
        .register_blocking::<PlayerInputEvent, _>(
            Arc::new(Consume(active.clone())),
            EventPriority::Normal,
            None,
        );
    active
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_ridden_horse_charges_once_per_release_on_the_current_seat() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, horse::HorseEntity};
    use crate::plugin::api::events::entity::horse_jump::HorseJumpEvent;
    use pumpkin_protocol::java::server::play::SPlayerInput;
    use std::sync::atomic::Ordering::Relaxed;
    struct LockOnce(std::sync::Weak<crate::entity::player::Player>, AtomicBool);
    impl EventRwHandler<HorseJumpEvent> for LockOnce {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut HorseJumpEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !self.1.swap(true, Relaxed)
                    && let Some(driver) = self.0.upgrade()
                {
                    driver.set_movement_locked(true);
                }
            })
        }
    }
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (driver, _packets) = bedrock_rider(&server, &world, "Driver").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    horse.mob_entity.read_legacy_saddle(true);
    world.spawn_entity(horse.clone());
    let mount = horse.get_entity();
    mount.add_passenger_silently(horse.clone(), driver.clone());
    let send = |tick, flag| {
        client.handle_player_auth_input(
            &driver,
            vehicle_prediction_input(horse.as_ref(), tick, Some(flag)),
            &server,
        );
    };
    for tick in 1..=10 {
        send(tick, InputData::JumpCurrentRaw);
    }
    assert_eq!(driver.take_mount_jump(), None);
    send(11, InputData::JumpReleasedRaw);
    send(12, InputData::Up);
    mount.on_ground.store(true, Relaxed);
    horse.tick(horse.as_ref(), &server);
    assert!(
        mount.pos.load().y > CENTER.y,
        "charged release did not lift the horse"
    );
    assert!(driver.get_entity().has_vehicle());
    send(11, InputData::JumpReleasedRaw);
    assert_eq!(driver.take_mount_jump(), None);
    for tick in 13..=25 {
        send(tick, InputData::JumpCurrentRaw);
    }
    send(26, InputData::JumpReleasedRaw);
    assert_eq!(driver.take_mount_jump(), Some(86));
    send(27, InputData::JumpCurrentRaw);
    send(28, InputData::JumpCurrentRaw);
    assert!(driver.get_entity().stop_riding());
    mount.add_passenger_silently(horse.clone(), driver.clone());
    send(29, InputData::JumpReleasedRaw);
    assert_eq!(driver.take_mount_jump(), None);

    check_pending_landing_jump(&driver, mount, &send);

    server
        .plugin_manager
        .register_blocking::<HorseJumpEvent, _>(
            Arc::new(LockOnce(Arc::downgrade(&driver), AtomicBool::new(false))),
            EventPriority::Normal,
            None,
        );
    send(42, InputData::JumpCurrentRaw);
    send(43, InputData::JumpReleasedRaw);
    assert_eq!(driver.horse_jump_scale(mount), None);
    assert!(driver.is_movement_locked());
    driver.set_movement_locked(false);
    send(44, InputData::JumpCurrentRaw);
    send(45, InputData::JumpReleasedRaw);
    assert_eq!(driver.horse_jump_scale(mount), Some(0.4));

    // The travel tick consumes the last release during admission of a new frame.
    send(46, InputData::JumpCurrentRaw);
    send(47, InputData::JumpReleasedRaw);
    let consume = consume_jump_during_input(&server);
    send(48, InputData::Up);
    assert_eq!(driver.mount_input(), Some(SPlayerInput::FORWARD));
    assert_eq!(driver.take_mount_jump(), None);
    send(49, InputData::JumpCurrentRaw);
    send(50, InputData::JumpReleasedRaw);
    send(51, InputData::JumpCurrentRaw);
    consume.store(true, Relaxed);
    send(52, InputData::JumpReleasedRaw);
    assert_eq!(driver.take_mount_jump(), Some(0));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_ridden_horse_loses_control_when_the_saddle_changes() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, horse::HorseEntity};
    use crate::plugin::api::events::entity::horse_jump::HorseJumpEvent;
    use pumpkin_data::{data_component_impl::EquipmentSlot, item_stack::ItemStack};
    struct Unsaddle(
        Arc<HorseEntity>,
        std::sync::Weak<crate::entity::player::Player>,
        AtomicBool,
    );
    impl EventRwHandler<HorseJumpEvent> for Unsaddle {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut HorseJumpEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.2.swap(true, Ordering::Relaxed)
                    && let Some(driver) = self.1.upgrade()
                {
                    let mount = self.0.get_entity();
                    mount.remove_passenger_sync(driver.entity_id());
                    mount.add_passenger_silently(self.0.clone(), driver);
                    return;
                }
                self.0
                    .mob_entity
                    .set_item_slot(&EquipmentSlot::SADDLE, ItemStack::EMPTY.clone());
            })
        }
    }
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (driver, _packets) = bedrock_rider(&server, &world, "Driver").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    horse.mob_entity.read_legacy_saddle(true);
    world.spawn_entity(horse.clone());
    let mount = horse.get_entity();
    mount.add_passenger_silently(horse.clone(), driver.clone());
    let send = |tick, flag| {
        client.handle_player_auth_input(
            &driver,
            vehicle_prediction_input(horse.as_ref(), tick, Some(flag)),
            &server,
        );
    };
    server
        .plugin_manager
        .register_blocking::<HorseJumpEvent, _>(
            Arc::new(Unsaddle(
                horse.clone(),
                Arc::downgrade(&driver),
                AtomicBool::new(false),
            )),
            EventPriority::Normal,
            None,
        );
    send(1, InputData::JumpCurrentRaw);
    send(2, InputData::JumpReleasedRaw);
    send(3, InputData::Up);
    mount.on_ground.store(true, Ordering::Relaxed);
    horse.tick(horse.as_ref(), &server);
    assert!(horse.mob_entity.is_slot_empty(&EquipmentSlot::SADDLE));
    assert_eq!(mount.pos.load(), CENTER);
    assert!(driver.get_entity().has_vehicle());
    send(4, InputData::JumpCurrentRaw);
    send(5, InputData::JumpReleasedRaw);
    horse.mob_entity.read_legacy_saddle(true);
    assert_eq!(driver.take_mount_jump(), None);
    send(6, InputData::JumpCurrentRaw);
    send(7, InputData::JumpReleasedRaw);
    horse
        .mob_entity
        .set_item_slot(&EquipmentSlot::SADDLE, ItemStack::EMPTY.clone());
    horse.mob_entity.read_legacy_saddle(true);
    assert_eq!(driver.take_mount_jump(), None);
    let revision = driver.get_entity().riding_revision();
    send(8, InputData::JumpCurrentRaw);
    send(9, InputData::JumpReleasedRaw);
    send(10, InputData::Up);
    mount.on_ground.store(true, Ordering::Relaxed);
    horse.tick(horse.as_ref(), &server);
    assert_ne!(driver.get_entity().riding_revision(), revision);
    assert_eq!(mount.pos.load(), CENTER);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_ridden_horse_uses_current_input_instead_of_predicted_position() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, horse::HorseEntity};
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (driver, _packets) = bedrock_rider(&server, &world, "Driver").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    horse.mob_entity.read_legacy_saddle(true);
    world.spawn_entity(horse.clone());
    let mount = horse.get_entity();
    mount.add_passenger_silently(horse.clone(), driver.clone());
    let mut packet = vehicle_prediction_input(horse.as_ref(), 1, Some(InputData::Up));
    packet.position.x += 100.0;
    client.handle_player_auth_input(&driver, packet, &server);
    assert_eq!(mount.pos.load(), CENTER);
    horse.tick(horse.as_ref(), &server);
    let step = mount.pos.load().z - CENTER.z;
    assert!(step > 0.0 && step < 1.0, "server travel step {step}");
    driver
        .tick_counter
        .fetch_add(6, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(driver.mount_input(), None);
    client.handle_player_auth_input(
        &driver,
        vehicle_prediction_input(horse.as_ref(), 2, Some(InputData::Up)),
        &server,
    );
    assert!(driver.mount_input().is_some());
    assert!(driver.get_entity().stop_riding());
    mount.add_passenger_silently(horse.clone(), driver.clone());
    assert!(driver.get_entity().has_vehicle());
    mount.velocity.store(Vector3::new(0.25, 0.0, 0.0));
    let before = mount.pos.load();
    horse.tick(horse.as_ref(), &server);
    assert_eq!(mount.pos.load().z, before.z);
    assert!(mount.pos.load().x > before.x);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cushion_sounds_require_a_committed_seat_and_live_carrier() -> TestResult {
    use crate::entity::decoration::cushion::CushionEntity;
    use pumpkin_data::item_stack::ItemStack;
    #[derive(Default)]
    struct SeatSounds(Mutex<Vec<i32>>);
    impl EventRwHandler<PacketSentEvent> for SeatSounds {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.packet_id == CSoundEffect::to_id(CURRENT_MC_VERSION)
                    && let Ok(id) = event.payload.as_ref().get_var_int()
                    && [
                        Sound::EntityCushionSit as i32,
                        Sound::EntityCushionGetUp as i32,
                    ]
                    .contains(&(id.0 - 1))
                {
                    self.0
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(id.0 - 1);
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let (player, _peer) = java_rider(&server, &world, "Rider")?;
    let client = player.client.java().ok_or("Missing Java client")?;
    client.set_player(player.clone());
    let cushion = Arc::new(CushionEntity::new(
        Entity::new(world.clone(), CENTER, &EntityType::CUSHION),
        0,
    ));
    world.spawn_entity(cushion.clone());
    player.get_entity().set_pos(CENTER);
    let sounds = Arc::new(SeatSounds::default());
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(sounds.clone(), EventPriority::Normal, None);
    let mut hand = ItemStack::EMPTY.clone();
    assert!(cushion.interact(&player, &mut hand));
    assert!(cushion.has_passenger(player.as_ref()));
    assert!(!cushion.interact(&player, &mut hand));
    assert!(player.get_entity().stop_riding());
    assert!(cushion.interact(&player, &mut hand));
    assert!(!player.get_entity().has_vehicle());
    java_writer_fence(client).await?;
    assert_eq!(
        *sounds.0.lock().unwrap_or_else(PoisonError::into_inner),
        [
            Sound::EntityCushionSit as i32,
            Sound::EntityCushionGetUp as i32
        ]
    );
    client.clear_player();
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn nautilus_variants_turn_across_the_yaw_boundary_and_dive() -> TestResult {
    use crate::entity::passive::{nautilus::NautilusEntity, zombie_nautilus::ZombieNautilusEntity};
    use pumpkin_protocol::java::server::play::SPlayerInput;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    activate_origin_chunk(&world);
    let (driver, _peer) = java_rider(&server, &world, "Driver")?;
    let mounts: [Arc<dyn EntityBase>; 2] = [
        NautilusEntity::new(Entity::new(world.clone(), CENTER, &EntityType::NAUTILUS)),
        ZombieNautilusEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::ZOMBIE_NAUTILUS,
        )),
    ];
    for mount in mounts {
        let mob = mount.get_mob().ok_or("missing nautilus")?;
        mob.as_tamable().ok_or("missing tamable")?.set_tame(true);
        mob.get_mob_entity().read_legacy_saddle(true);
        world.spawn_entity(mount.clone());
        let entity = mount.get_entity();
        entity.add_passenger_silently(mount.clone(), driver.clone());
        assert!(mount.get_controlling_passenger().is_some());
        driver.get_entity().set_rotation(-170.0, 30.0);
        entity.set_rotation(170.0, 0.0);
        mob.tick_ridden(&driver);
        assert_eq!((entity.yaw.load(), entity.pitch.load()), (180.0, 15.0));
        let forward = mob
            .ridden_input(&driver, SPlayerInput::FORWARD)
            .ok_or("missing input")?;
        assert!(forward.y < -0.49 && forward.z > 0.86);
        assert!(mob.ridden_speed(&driver) > 0.0);
        let backward = mob
            .ridden_input(&driver, SPlayerInput::BACKWARD)
            .ok_or("missing reverse")?;
        assert_eq!(backward, forward * -0.5);
        assert!(driver.get_entity().stop_riding());
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn ghastling_keeps_passenger_capacity_but_cannot_wear_a_harness() -> TestResult {
    use crate::entity::{ageable::AgeableMob, mob::Mob, passive::happy_ghast::HappyGhastEntity};
    use pumpkin_data::data_component_impl::EquipmentSlot;
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, _peer) = java_rider(&server, &world, "Rider")?;
    let ghast = HappyGhastEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HAPPY_GHAST));
    world.spawn_entity(ghast.clone());
    ghast.set_baby(true);
    assert_eq!(ghast.max_passengers(), 4);
    assert!(!ghast.is_flying_vehicle());
    assert!(!ghast.can_use_slot(&EquipmentSlot::BODY));
    ghast.do_player_ride(&rider);
    assert!(!rider.get_entity().has_vehicle());
    ghast.set_baby(false);
    assert!(ghast.is_flying_vehicle());
    assert!(ghast.can_use_slot(&EquipmentSlot::BODY));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn vehicle_vibration_resonates_at_adjacent_amethyst() -> TestResult {
    use crate::block::entities::{BlockEntity, sculk_sensor::SculkSensorBlockEntity};
    use crate::world::game_event::GameEventContext;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (rider, peer) = java_rider(&server, &world, "Rider")?;
    let origin = BlockPos::new(2, 64, 8).to_centered_f64();
    rider.get_entity().set_pos(origin);
    let chunk = ChunkData::empty_sync(0, 0);
    // The second sensor is out of range of the placement and the first sensor,
    // but exactly eight blocks from the resonator.
    let first = Arc::new(SculkSensorBlockEntity::new(BlockPos::new(6, 64, 8)));
    let second = Arc::new(SculkSensorBlockEntity::new(BlockPos::new(15, 64, 8)));
    chunk.set_block_absolute_y(6, 64, 8, Block::SCULK_SENSOR.default_state.id);
    chunk.set_block_absolute_y(7, 64, 8, Block::AMETHYST_BLOCK.default_state.id);
    chunk.set_block_absolute_y(15, 64, 8, Block::SCULK_SENSOR.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    world.add_block_entity(first.clone());
    world.add_block_entity(second.clone());
    super::vehicle_tests::activate_sensor_chunks(&world);
    world.emit_game_event_with_context(
        GameEvent::EntityPlace.name(),
        origin,
        &GameEventContext::new(Some(rider.as_ref()), Some(Block::STONE.default_state)),
    );
    for _ in 0..4 {
        world
            .level_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .world_age += 1;
        first.tick(&world);
    }
    let mut tag = NbtCompound::new();
    second.write_nbt(&mut tag);
    let echo = tag
        .get_compound("listener")
        .and_then(|data| data.get_compound("selector"))
        .and_then(|selector| selector.get_compound("event"))
        .ok_or("missing resonance")?;
    assert_eq!(echo.get_string("game_event"), Some("minecraft:resonate_14"));
    assert_eq!(
        echo.get_uuid("source"),
        Some(rider.get_entity().entity_uuid)
    );
    assert_eq!(echo.get_float("distance"), Some(8.0));

    java_writer_fence(rider.client.java().ok_or("missing Java client")?).await?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let mut tones = Vec::new();
    loop {
        let packet =
            tokio::time::timeout(std::time::Duration::from_secs(5), decoder.get_raw_packet())
                .await??;
        if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
            break;
        }
        let mut payload = packet.payload.as_ref();
        if packet.id == CSoundEffect::to_id(CURRENT_MC_VERSION)
            && payload.get_var_int()?.0 == Sound::BlockAmethystBlockResonate as i32 + 1
        {
            let _category = payload.get_var_int()?;
            assert_eq!(
                [
                    payload.get_i32_be()?,
                    payload.get_i32_be()?,
                    payload.get_i32_be()?
                ],
                [60, 516, 68]
            );
            assert_eq!(payload.get_f32_be()?.to_bits(), 1.0f32.to_bits());
            tones.push(payload.get_f32_be()?.to_bits());
        }
    }
    assert_eq!(tones, [((10.0f64 / 12.0).exp2() as f32).to_bits()]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn vehicle_vibration_reload_retries_particle_for_late_java_viewer() -> TestResult {
    use crate::block::entities::{BlockEntity, sculk_sensor::SculkSensorBlockEntity};
    use pumpkin_data::{game_event::PositionSourceType, particle::Particle};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_protocol::java::{
        client::play::{CKeepAlive, CParticle},
        packet_decoder::TCPNetworkDecoder,
    };
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let pos = BlockPos::new(8, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 64, 8, Block::SCULK_SENSOR.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let sensor = Arc::new(SculkSensorBlockEntity::new(pos));
    world.add_block_entity(sensor.clone());
    let origin = BlockPos::new(2, 64, 8).to_centered_f64();
    world.emit_game_event(GameEvent::Step.name(), origin);
    let advance = |sensor: &SculkSensorBlockEntity| {
        world
            .level_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .world_age += 1;
        sensor.tick(&world);
    };
    advance(&sensor);
    let mut tag = NbtCompound::new();
    sensor.write_nbt(&mut tag);
    let restored = Arc::new(SculkSensorBlockEntity::from_nbt(&tag, pos));
    world.add_block_entity(restored.clone());
    advance(&restored);
    let (viewer, peer) = java_rider(&server, &world, "Viewer")?;
    viewer.get_entity().set_pos(origin);
    advance(&restored);
    advance(&restored);
    java_writer_fence(viewer.client.java().ok_or("missing Java client")?).await?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let mut delays = Vec::new();
    loop {
        let packet =
            tokio::time::timeout(std::time::Duration::from_secs(5), decoder.get_raw_packet())
                .await??;
        if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
            break;
        }
        let mut payload = packet.payload.as_ref();
        if packet.id == CParticle::to_id(CURRENT_MC_VERSION)
            && payload.get_var_int()?.0 == i32::from(Particle::Vibration.to_id())
        {
            assert_eq!(payload.get_var_int()?.0, PositionSourceType::Block.to_id());
            assert_eq!(payload.get_i64_be()?, pos.as_long());
            delays.push(payload.get_var_int()?.0);
            assert!(!payload.get_bool()?);
            assert!(!payload.get_bool()?);
            let start = Vector3::new(
                payload.get_f64_be()?,
                payload.get_f64_be()?,
                payload.get_f64_be()?,
            );
            assert_eq!(start, origin.add_raw(2.0, 0.0, 0.0));
        }
    }
    assert_eq!(delays, [4]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cargo_screens_follow_vehicle_range_and_removal() -> TestResult {
    use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};
    use pumpkin_data::item_stack::ItemStack;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (java, _peer) = java_rider(&server, &world, "JavaCargo")?;
    let (bedrock, _packets) = bedrock_rider(&server, &world, "BedrockCargo").await?;
    for player in [&java, &bedrock] {
        player.get_entity().set_pos(CENTER);
        player.get_entity().set_sneaking(true);
        let vehicles: [Arc<dyn EntityBase>; 3] = [
            Arc::new(BoatEntity::new(Entity::new(
                world.clone(),
                CENTER,
                &EntityType::OAK_CHEST_BOAT,
            ))),
            Arc::new(AbstractMinecart::new(
                world.clone(),
                CENTER,
                MinecartType::Chest,
            )),
            Arc::new(AbstractMinecart::new(
                world.clone(),
                CENTER,
                MinecartType::Hopper,
            )),
        ];
        for vehicle in vehicles {
            assert!(world.spawn_entity(vehicle.clone()));
            assert!(vehicle.interact(player, &mut ItemStack::EMPTY.clone()));
            let screen = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let valid = || {
                let handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
                assert_ne!(handler.sync_id(), 0);
                handler.can_use(player.as_ref())
            };
            assert!(valid());
            vehicle.get_entity().set_pos(CENTER.add_raw(12.0, 0.0, 0.0));
            assert!(!valid());
            vehicle.get_entity().set_pos(CENTER.add_raw(6.0, 0.0, 0.0));
            assert!(valid());
            world.remove_entity(vehicle.as_ref());
            assert!(vehicle.get_entity().is_removed());
            assert!(!valid());
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hopper_cart_quick_move_starts_player_slots_after_five_cargo_slots() -> TestResult {
    use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    activate_origin_chunk(&world);
    let (player, _peer) = java_rider(&server, &world, "HopperCargo")?;
    player.get_entity().set_pos(CENTER);
    let cart = Arc::new(AbstractMinecart::new(
        world.clone(),
        CENTER,
        MinecartType::Hopper,
    ));
    assert!(world.spawn_entity(cart.clone()));
    player
        .inventory()
        .set_stack(9, ItemStack::new(1, &Item::DIAMOND));
    assert!(cart.interact(&player, &mut ItemStack::EMPTY.clone()));
    let cargo = cart.get_container_inventory().ok_or("missing hopper")?;
    let moved = {
        let screen = player
            .current_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        assert_ne!(handler.sync_id(), 0);
        handler.quick_move(player.as_ref(), 5)
    };
    assert_eq!(moved.item, &Item::DIAMOND);
    assert!(player.inventory().get_stack(9).is_empty());
    assert_eq!(cargo.get_stack(0).item, &Item::DIAMOND);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn busy_boat_reports_incomplete_save_without_losing_dragon_fight() -> TestResult {
    use crate::entity::ai::test_support::world_in_dimension;
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
    use pumpkin_world::world_info::data_files::read_saved_data;
    use std::{future::poll_fn, task::Poll};
    let folder = tempfile::tempdir()?;
    let world = world_in_dimension(&folder, Dimension::THE_END);
    world
        .dragon_fight
        .as_ref()
        .ok_or("missing fight")?
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .previously_killed = true;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    world.spawn_entity_non_save(boat.clone());
    let cargo = boat.get_container_inventory().ok_or("missing cargo")?;
    cargo.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    let mut save = std::pin::pin!(world.save_for_shutdown());
    let result = poll_fn(|cx| {
        let mut result = Poll::Pending;
        assert!(cargo.update_stack(0, &mut |_| {
            result = save.as_mut().poll(cx);
            true
        }));
        result
    })
    .await;
    assert!(result.is_err());
    let saved = read_saved_data(
        &world.level.level_folder.dim_folder,
        super::dragon_fight::SAVE_FILE,
    )?
    .ok_or("missing fight save")?;
    assert_eq!(saved.get_bool("previously_killed"), Some(true));
    world.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn incomplete_vehicle_save_preserves_the_previous_raid_wave() -> TestResult {
    use crate::entity::ai::test_support::world_in_dimension;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::{difficulty::Difficulty, math::position::BlockPos};
    use pumpkin_world::world_info::data_files::read_raids;
    let folder = tempfile::tempdir()?;
    let world = world_in_dimension(&folder, Dimension::THE_END);
    let pos = BlockPos::new(8, 64, 8);
    let set_wave = |wave| {
        let mut raid = super::raid::Raid::new(1, pos, Difficulty::Normal);
        raid.started = true;
        raid.groups_spawned = wave;
        world.raids.lock().unwrap().raid_map.insert(1, raid);
    };
    let saved_wave = || read_raids(&world.level.level_folder.dim_folder).raids[0].groups_spawned;
    set_wave(1);
    world.save_for_shutdown().await?;
    assert_eq!(saved_wave(), 1);
    set_wave(2);
    let claim = world.claim_vehicle_drop(pos.chunk_position());
    assert!(world.save_for_shutdown().await.is_err());
    assert_eq!(saved_wave(), 1);
    drop(claim);
    world.save_dimension_data(false).await?;
    assert_eq!(saved_wave(), 1);
    world.save_for_shutdown().await?;
    assert_eq!(saved_wave(), 2);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn busy_arena_boat_keeps_the_periodic_save_pending_until_retry() -> TestResult {
    use crate::entity::ai::test_support::world_in_dimension;
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
    use std::{future::poll_fn, task::Poll};
    let folder = tempfile::tempdir()?;
    let world = world_in_dimension(&folder, Dimension::THE_END);
    let fight = world.dragon_fight.as_ref().ok_or("missing fight")?;
    fight
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .arena_revision = 1;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    let pos = boat.get_entity().chunk_pos.load();
    assert!(
        fight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .arena_chunks()
            .any(|chunk| chunk == pos)
    );
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    world.spawn_entity_non_save(boat.clone());
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    cargo.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    let mut save = std::pin::pin!(world.save_dimension_data(false));
    let result = poll_fn(|cx| {
        let mut result = Poll::Pending;
        assert!(cargo.update_stack(0, &mut |_| {
            result = save.as_mut().poll(cx);
            true
        }));
        result
    })
    .await;
    assert!(result.is_err());
    assert!(
        pumpkin_world::world_info::data_files::read_saved_data(
            &world.level.level_folder.dim_folder,
            super::dragon_fight::SAVE_FILE,
        )?
        .is_none()
    );
    assert_eq!(
        fight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .arena_revision,
        1
    );
    world.save_dimension_data(false).await?;
    assert_eq!(
        fight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .arena_revision,
        0
    );
    assert_eq!(
        chunk
            .data
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len(),
        1
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn final_save_rejects_pending_boat_drops_until_cargo_is_persisted() -> TestResult {
    verify_pending_boat_drops(DropSave::Shutdown).await
}

#[tokio::test]
async fn pending_boat_drops_before_chunk_activation_survive_shutdown() -> TestResult {
    verify_pending_boat_drops(DropSave::BeforeActivation).await
}

#[tokio::test]
async fn deferred_boat_drops_survive_the_next_unload_sweep() -> TestResult {
    verify_pending_boat_drops(DropSave::Unload).await
}

enum DropSave {
    Shutdown,
    BeforeActivation,
    Unload,
}

async fn verify_pending_boat_drops(save: DropSave) -> TestResult {
    use crate::entity::{RemovalReason, ai::test_support::world as test_world};
    use pumpkin_data::{item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    let pos = boat.get_entity().chunk_pos.load();
    if !matches!(save, DropSave::BeforeActivation) {
        let chunk = world.level.get_entity_chunk(pos).await;
        assert!(world.activate_entity_chunk(&chunk).is_some());
    }
    world.spawn_entity_non_save(boat.clone());
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let owner = world.clone();
    let edit = tokio::task::spawn_blocking(move || {
        let mut entered = Some(entered);
        cargo.update_stack(0, &mut |slot| {
            *slot = ItemStack::new(3, &Item::DIAMOND);
            assert!(owner.remove_entity_with_reason(boat.as_ref(), RemovalReason::Killed));
            if let Some(sender) = entered.take() {
                let _ = sender.send(());
            }
            wait.recv_timeout(std::time::Duration::from_secs(30))
                .is_ok()
        })
    });
    paused.await?;
    if matches!(save, DropSave::Unload) {
        world.remove_entities_in_chunks([pos]).await;
        world.level.clean_entity_chunks([pos]);
        assert!(
            world
                .level
                .get_entity_chunk_sync(&pos)
                .is_some_and(|chunk| chunk.live.load(Ordering::Acquire))
        );
        resume.send(())?;
        assert!(edit.await?);
        world.flush_vehicle_drops();
        let retry = world.entity_chunks_to_clean();
        assert!(retry.contains(&pos));
        world.remove_entities_in_chunks(&retry).await;
        world.level.clean_entity_chunks(&retry);
        world.level.shutdown().await;
    } else {
        let witness = SaveWitness::outside_origin(&world);
        let mut shutdown = std::pin::pin!(world.shutdown());
        witness.wait_for_capture(shutdown.as_mut()).await;
        resume.send(())?;
        assert!(edit.await?);
        shutdown.await?;
    }

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened
        .activate_entity_chunk(&saved)
        .ok_or("already active")?;
    assert_eq!(loaded.len(), 1);
    let stack = loaded[0]
        .get_item_entity()
        .ok_or("missing cargo")?
        .get_item_stack()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(stack.item, &Item::DIAMOND);
    assert_eq!(stack.item_count, 3);
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_rejects_disconnect_during_spawn() -> TestResult {
    verify_vehicle_departure(DeparturePath::Boat, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_placement_rejects_disconnect_during_spawn() -> TestResult {
    verify_vehicle_departure(DeparturePath::Cart, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_placement_bedrock_rejects_departure() -> TestResult {
    verify_vehicle_departure(DeparturePath::Bedrock, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_placement_registry_rejects_departure() -> TestResult {
    verify_vehicle_departure(DeparturePath::Registry, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_saves_remainder_on_departure() -> TestResult {
    for case in [(1, false), (2, false), (2, true)] {
        verify_vehicle_departure(DeparturePath::Boat, Some(case)).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minecart_placement_saves_remainder_on_departure() -> TestResult {
    for case in [(1, false), (2, false), (2, true)] {
        verify_vehicle_departure(DeparturePath::Cart, Some(case)).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn block_rocket_saves_remainder_on_departure() -> TestResult {
    for path in [DeparturePath::BedrockRocket, DeparturePath::Rocket] {
        verify_vehicle_departure(path, Some((1, false))).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_vehicle_overflow_saves_only_the_uninserted_remainder() -> TestResult {
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use pumpkin_data::{
        data_component_impl::{MaxStackSizeImpl, UseRemainderImpl},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::player::player_inventory::PlayerInventory;

    struct CancelDrop(Arc<crate::entity::player::Player>);
    impl EventRwHandler<EntitySpawnEvent> for CancelDrop {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::ITEM.id.to_string() {
                    event.cancelled = true;
                    self.0
                        .inventory()
                        .set_held_item(ItemStack::new(1, &Item::DIAMOND));
                }
            })
        }
    }

    for path in [
        DeparturePath::Boat,
        DeparturePath::Cart,
        DeparturePath::Bedrock,
    ] {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (player, _java, _bedrock) = if matches!(path, DeparturePath::Bedrock) {
            let (player, peer) = bedrock_rider(&server, &world, "Notch").await?;
            (player, None, Some(peer))
        } else {
            let (player, peer) = java_rider(&server, &world, "Notch")?;
            (player, Some(peer), None)
        };
        let boat = matches!(path, DeparturePath::Boat);
        let mut stack = ItemStack::new(
            2,
            if boat {
                &Item::OAK_BOAT
            } else {
                &Item::MINECART
            },
        );
        stack.set_data_component(MaxStackSizeImpl { size: 2 });
        stack.set_data_component(UseRemainderImpl {
            remainder: Some(ItemStack::new(2, &Item::STICK)),
        });
        let inventory = player.inventory();
        inventory.set_held_item(stack.clone());
        inventory.set_slot(1, ItemStack::new(63, &Item::STICK));
        for slot in 2..PlayerInventory::MAIN_SIZE {
            inventory.set_slot(slot, ItemStack::new(64, &Item::DIRT));
        }
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                Arc::new(CancelDrop(player.clone())),
                EventPriority::Normal,
                None,
            );
        path.place(&server, &world, &player, &stack)?;
        assert_eq!(inventory.held_item().item, &Item::DIAMOND);
        assert_eq!(inventory.get_slot(1).item_count, 64);
        assert_eq!(dropped_boat_remainders(&world), 0);
        assert_eq!(
            boat_placement_actors(&world).len()
                + super::minecart_placement_tests::placed_minecarts(&world),
            1
        );
        player.disconnect_and_save(&server).await;
        let saved = server
            .player_data_storage
            .load_data(&player.gameprofile.id)?
            .ok_or("missing player")?;
        assert_eq!(
            saved
                .get_list("PumpkinBeaconRefunds")
                .ok_or("missing remainder")?,
            &[pumpkin_nbt::tag::NbtTag::Compound(
                ItemStack::new(1, &Item::STICK)
                    .to_nbt()
                    .ok_or("missing stick")?
            )]
        );
        world.level.shutdown().await;
    }
    Ok(())
}

enum DeparturePath {
    Rocket,
    BedrockRocket,
    Boat,
    Cart,
    Bedrock,
    Registry,
}

async fn verify_vehicle_departure(
    path: DeparturePath,
    after_debit: Option<(u8, bool)>,
) -> TestResult {
    use super::minecart_placement_tests::placed_minecarts;
    use pumpkin_data::{
        data_component_impl::{MaxStackSizeImpl, UseRemainderImpl},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::player::player_inventory::PlayerInventory;

    let boat = matches!(path, DeparturePath::Boat);
    let rocket = matches!(path, DeparturePath::Rocket | DeparturePath::BedrockRocket);
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _java, _bedrock) =
        if matches!(path, DeparturePath::Bedrock | DeparturePath::BedrockRocket) {
            let (player, peer) = bedrock_rider(&server, &world, "Notch").await?;
            (player, None, Some(peer))
        } else {
            let (player, peer) = java_rider(&server, &world, "Notch")?;
            (player, Some(peer), None)
        };
    let (count, full) = after_debit.unwrap_or((1, false));
    let mut stack = ItemStack::new(
        count,
        if boat {
            &Item::OAK_BOAT
        } else if rocket {
            &Item::FIREWORK_ROCKET
        } else {
            &Item::MINECART
        },
    );
    let stick = ItemStack::new(1, &Item::STICK);
    if after_debit.is_some() {
        stack.set_data_component(MaxStackSizeImpl { size: 2 });
        stack.set_data_component(UseRemainderImpl {
            remainder: Some(stick.clone()),
        });
    }
    register_placement_departure(&server, &player, after_debit.is_some());
    let inventory = player.inventory();
    let offhand = matches!(path, DeparturePath::BedrockRocket);
    if offhand {
        inventory.set_held_item(ItemStack::new(1, &Item::OAK_BOAT));
        inventory.set_slot(PlayerInventory::OFF_HAND_SLOT, stack.clone());
    } else {
        inventory.set_held_item(stack.clone());
    }
    if full {
        for slot in 1..PlayerInventory::MAIN_SIZE {
            inventory.set_slot(slot, ItemStack::new(64, &Item::DIRT));
        }
    }
    path.place(&server, &world, &player, &stack)?;
    let id = player.gameprofile.id;
    assert!(player.is_disconnecting());
    assert!(world.get_player_by_uuid(id).is_none());
    let saved = server
        .player_data_storage
        .load_data(&id)?
        .ok_or("missing departure snapshot")?;
    let inventory = saved.get_list("Inventory").ok_or("missing inventory")?;
    let mut expected = Vec::new();
    let mut save_slot = |slot: i8, item: &ItemStack| -> TestResult {
        let mut data = item.to_nbt().ok_or("missing item")?;
        data.put_byte("Slot", slot);
        expected.push(pumpkin_nbt::tag::NbtTag::Compound(data));
        Ok(())
    };
    if after_debit.is_some() {
        if offhand {
            save_slot(0, &ItemStack::new(1, &Item::OAK_BOAT))?;
            save_slot(-106, &stick)?;
        } else if count == 1 {
            save_slot(0, &stick)?;
        } else {
            stack.set_count(1);
            save_slot(0, &stack)?;
            if full {
                for slot in 1..PlayerInventory::MAIN_SIZE {
                    save_slot(slot as i8, &ItemStack::new(64, &Item::DIRT))?;
                }
            } else {
                save_slot(1, &stick)?;
            }
        }
        assert_eq!(dropped_boat_remainders(&world), usize::from(full));
        assert_eq!(boat_placement_actors(&world).len(), usize::from(boat));
        assert_eq!(placed_minecarts(&world), usize::from(!boat && !rocket));
    } else {
        save_slot(0, &stack)?;
        assert!(boat_placement_actors(&world).is_empty());
        assert_eq!(placed_minecarts(&world), 0);
        assert_eq!(player.inventory().held_item().uid, stack.uid);
    }
    assert_eq!(inventory, expected.as_slice());
    world.level.shutdown().await;
    Ok(())
}

fn register_placement_departure(
    server: &Server,
    player: &Arc<crate::entity::player::Player>,
    after_debit: bool,
) {
    use crate::{
        entity::player::Player,
        plugin::api::events::{
            entity::entity_spawn::EntitySpawnEvent,
            player::player_statistic_increment::PlayerStatisticIncrementEvent,
        },
    };
    struct LeaveAfterDebit;
    impl EventRwHandler<PlayerStatisticIncrementEvent> for LeaveAfterDebit {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.statistic_id.starts_with("Used:") && !event.player.is_disconnecting() {
                    event.player.disconnect_and_save(server).await;
                }
            })
        }
    }

    struct LeaveOnSpawn(Arc<Player>);
    impl EventRwHandler<EntitySpawnEvent> for LeaveOnSpawn {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::OAK_BOAT.id.to_string()
                    || event.entity_type == EntityType::MINECART.id.to_string()
                {
                    self.0.disconnect_and_save(server).await;
                }
            })
        }
    }

    if after_debit {
        server
            .plugin_manager
            .register_blocking::<PlayerStatisticIncrementEvent, _>(
                Arc::new(LeaveAfterDebit),
                EventPriority::Normal,
                None,
            );
    } else {
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                Arc::new(LeaveOnSpawn(player.clone())),
                EventPriority::Normal,
                None,
            );
    }
}

impl DeparturePath {
    fn place(
        &self,
        server: &Arc<Server>,
        world: &World,
        player: &Arc<crate::entity::player::Player>,
        stack: &pumpkin_data::item_stack::ItemStack,
    ) -> TestResult {
        use super::minecart_placement_tests::cart_rail_click;
        use pumpkin_protocol::bedrock::server::inventory_transaction::TransactionData;
        use pumpkin_util::{Hand, math::position::BlockPos};
        if matches!(self, Self::Boat) {
            boat_placement_platform(world);
            player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
            server
                .item_registry
                .on_use_with_rotation(stack, player, 0.0, 45.0, Hand::Right);
        } else {
            player.get_entity().set_pos(Vector3::new(8.5, 65.0, 6.5));
            let chunk = ChunkData::empty_sync(0, 0);
            chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
            chunk.set_block_absolute_y(8, 65, 8, Block::RAIL.default_state.id);
            world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
            let rail = BlockPos::new(8, 65, 8);
            if let Some(client) = player.client.bedrock() {
                let mut packet = bedrock_use_item_transaction(0, stack, 0);
                let TransactionData::UseItem(data) = &mut packet.transaction_data else {
                    return Err("missing transaction".into());
                };
                if matches!(self, Self::BedrockRocket) {
                    data.hand =
                        pumpkin_protocol::bedrock::server::inventory_transaction::HandSlot::Offhand;
                }
                data.block_position = rail;
                data.item_in_hand_network_id = Some(stack.uid);
                client.handle_inventory_action(
                    player,
                    packet,
                    &mut crate::world::PacketRegions::default(),
                );
            } else if matches!(self, Self::Registry) {
                let mut supplied = stack.clone();
                server.item_registry.use_on_block(
                    &mut supplied,
                    player,
                    rail,
                    pumpkin_data::BlockDirection::Up,
                    Vector3::new(0.5, 0.5, 0.5),
                    &Block::RAIL,
                    server,
                );
                assert_eq!(supplied.item_count, 1);
            } else {
                player
                    .client
                    .java()
                    .ok_or("missing client")?
                    .handle_use_item_on(player, &cart_rail_click(rail, 1), server)?;
            }
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_arrival_retries_a_cancelled_first_teleport() -> TestResult {
    check_bedrock_arrival(ArrivalAction::Cancel).await?;
    check_bedrock_arrival(ArrivalAction::RelocateExit).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_vehicle_arrival_keeps_a_mount_from_change_dimension() -> TestResult {
    check_bedrock_arrival(ArrivalAction::Mount).await
}

enum ArrivalAction {
    Cancel,
    RelocateExit,
    Mount,
}

#[expect(
    clippy::too_many_lines,
    reason = "Compare the same dimension transfer and input sequence for each listener action"
)]
async fn check_bedrock_arrival(action: ArrivalAction) -> TestResult {
    use super::vehicle_tests::{bedrock_exit_position, bedrock_input_at, on_next_bedrock_teleport};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{bedrock::client::move_player::CMovePlayer, packet::Packet};

    struct MountOnChange(Arc<dyn EntityBase>);
    impl EventRwHandler<PacketSentEvent> for MountOnChange {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == pumpkin_protocol::bedrock::client::CChangeDimension::PACKET_ID
                {
                    assert!(
                        self.0
                            .get_entity()
                            .add_passenger_forced(self.0.clone(), event.player.clone())
                    );
                }
            })
        }
    }
    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let nether = server.create_world("nether".to_owned(), Dimension::THE_NETHER);
    let (player, mut packets) = bedrock_rider(&server, &world, "Rider").await?;
    let client = player.client.bedrock().ok_or("Missing Bedrock client")?;
    let mount = if matches!(action, ArrivalAction::Mount) {
        let pig = PigEntity::new(Entity::new(nether.clone(), CENTER, &EntityType::PIG));
        assert!(nether.spawn_entity(pig.clone()));
        server.plugin_manager.register_blocking(
            Arc::new(MountOnChange(pig.clone())),
            EventPriority::Normal,
            None,
        );
        Some(pig)
    } else {
        on_next_bedrock_teleport(&server, |event| event.cancelled = true);
        None
    };
    player
        .transfer_with_vehicle(
            super::portal::TeleportTransition::absolute(nether.clone(), CENTER, None, None),
            TeleportCause::Unknown,
            Some(crate::entity::TransferredSeat::capture(
                &Entity::new(nether.clone(), CENTER, &EntityType::MINECART),
                Arc::default(),
            )),
            crate::entity::player::VehicleTransfer::capture(
                &player,
                &world,
                player.get_entity().riding_revision(),
            ),
        )
        .ok_or("Missing source session")?
        .await;
    if let Some(pig) = &mount {
        assert_mounted(pig.get_entity(), player.get_entity());
    }
    assert!(player.is_changing_dimension.load(Ordering::Relaxed));
    if matches!(action, ArrivalAction::RelocateExit) {
        let pig = PigEntity::new(Entity::new(nether.clone(), CENTER, &EntityType::PIG));
        assert!(nether.spawn_entity(pig.clone()));
        pig.get_entity()
            .add_passenger_silently(pig.clone(), player.clone());
        assert_mounted(pig.get_entity(), player.get_entity());
        let relocated = CENTER.add_raw(2.0, 0.0, 0.0);
        on_next_bedrock_teleport(&server, move |event| {
            event.player.get_entity().set_pos(relocated);
        });
        pig.get_entity().remove_passenger(player.entity_id());
        assert!(!player.is_passenger());
        assert_eq!(player.get_entity().pos.load(), relocated);
        assert!(
            player.is_awaiting_teleport(),
            "lost dimension retry after relocation"
        );
    }
    let target = player.bedrock_pos().to_f32_lossy();
    let input = |tick, position| {
        let mut packet = bedrock_input_at(position);
        packet.tick.0 = tick;
        packet
            .input_data
            .set(InputData::HandledTeleport as usize, mount.is_none());
        client.handle_player_auth_input(&player, packet, &server);
    };
    if let Some(pig) = &mount {
        for tick in 1..=20 {
            input(tick, target);
            assert!(!player.is_changing_dimension.load(Ordering::Relaxed));
            assert!(player.has_client_loaded());
            assert!(!player.is_awaiting_teleport());
        }
        assert_mounted(pig.get_entity(), player.get_entity());
    } else {
        // Even an acknowledgement at the last transmitted position must not
        // complete an arrival that has never been sent.
        for tick in 1..=20 {
            input(tick, client.teleport_sent_pos.load());
            assert!(player.is_changing_dimension.load(Ordering::Relaxed));
        }
    }
    let mut teleports = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CMovePlayer::PACKET_ID
            && let Some(position) = bedrock_exit_position(&data, player.entity_id())?
        {
            teleports.push(position);
        }
    }
    if mount.is_some() {
        assert!(teleports.is_empty());
    } else {
        assert_eq!(teleports, [target]);
        input(21, target);
    }
    assert!(!player.is_awaiting_teleport());
    assert!(!player.is_changing_dimension.load(Ordering::Relaxed));
    assert!(player.has_client_loaded());
    client.clear_player();
    client.close().await;
    nether.level.shutdown().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn boat_contact_pass_still_ticks_portal_cooldown() -> TestResult {
    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    let entity = boat.get_entity();
    entity.portal_cooldown.store(2, Ordering::Relaxed);
    entity.base_tick(boat.as_ref());
    assert_eq!(entity.portal_cooldown.load(Ordering::Relaxed), 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vehicle_use_preserves_consume_listener_teleport() -> TestResult {
    use crate::plugin::api::events::player::player_item_consume::PlayerItemConsumeEvent;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::java::server::play::SUseItem;

    struct Turn;
    impl EventRwHandler<PlayerItemConsumeEvent> for Turn {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerItemConsumeEvent,
        ) -> BoxFuture<'a, ()> {
            event.player.request_teleport(CENTER, 90.0, 15.0);
            Box::pin(std::future::ready(()))
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let (player, _peer) = java_rider(&server, &world, "Turn")?;
    player.get_entity().set_pos(CENTER);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::OAK_BOAT));
    server
        .plugin_manager
        .register_blocking(Arc::new(Turn), EventPriority::Normal, None);
    player.client.java().ok_or("Java client")?.handle_use_item(
        &player,
        &SUseItem {
            hand: 0.into(),
            sequence: 1.into(),
            yaw: 0.0,
            pitch: 45.0,
        },
        &server,
    );
    assert!(player.is_awaiting_teleport());
    assert_eq!(player.rotation(), (90.0, 15.0));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_egg_replacement_prevents_publication_on_both_editions() -> TestResult {
    use crate::plugin::api::events::entity::creature_spawn::CreatureSpawnEvent;
    use pumpkin_data::{BlockDirection, item::Item, item_stack::ItemStack};
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_util::math::position::BlockPos;

    struct ReplaceOnce(AtomicBool);
    impl EventRwHandler<CreatureSpawnEvent> for ReplaceOnce {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut CreatureSpawnEvent,
        ) -> BoxFuture<'a, ()> {
            if self.0.swap(false, Ordering::Relaxed) {
                let inventory = event.player.as_ref().unwrap().inventory();
                let held = inventory.held_item();
                inventory.set_held_item(held.copy_with_count(held.item_count));
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world).set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    let (java, _peer) = java_rider(&server, &world, "EggJava")?;
    let (bedrock, _packets) = bedrock_rider(&server, &world, "EggBed").await?;
    let replace = Arc::new(ReplaceOnce(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking(replace.clone(), EventPriority::Normal, None);
    let pigs = || {
        world
            .entities
            .load()
            .iter()
            .filter(|e| e.get_entity().entity_type == &EntityType::PIG)
            .count()
    };
    let mut counts = Vec::new();
    for player in [&java, &bedrock] {
        player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
        let eggs = ItemStack::new(2, &Item::PIG_SPAWN_EGG);
        player.inventory().set_held_item(eggs.clone());
        let click = || -> TestResult {
            if let Some(client) = player.client.java() {
                client.handle_use_item_on(
                    player,
                    &SUseItemOn {
                        hand: 0.into(),
                        position: BlockPos::new(8, 63, 8),
                        face: i32::from(BlockDirection::Up.to_index()).into(),
                        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
                        inside_block: false,
                        is_against_world_border: false,
                        sequence: 1.into(),
                    },
                    &server,
                )?;
            } else {
                bedrock_boat_interaction(player, 0, &player.inventory().held_item(), 0)?;
            }
            Ok(())
        };
        let uses = || {
            player.get_stat(
                pumpkin_data::statistic::StatisticCategory::Used,
                i32::from(eggs.item.id),
            )
        };
        let start = pigs();
        replace.0.store(true, Ordering::Relaxed);
        click()?;
        let replacement = player.inventory().held_item();
        assert_ne!(replacement.uid, eggs.uid);
        assert_eq!(replacement.item_count, 2);
        let rejected = (pigs() - start, uses());
        click()?;
        assert_eq!(player.inventory().held_item().item_count, 1);
        counts.push((rejected, (pigs() - start, uses())));
    }
    assert_eq!(counts, [((0, 0), (1, 1)); 2]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_spawn_egg_checks_source_and_records_only_committed_vault_use() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_protocol::bedrock::server::inventory_transaction::TransactionData;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let platform = boat_placement_platform(&world);
    platform.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    let (player, _packets) = bedrock_rider(&server, &world, "EggSlot").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let eggs = ItemStack::new(3, &Item::PIG_SPAWN_EGG);
    player.inventory().set_held_item(eggs.clone());
    let click = |slot, stack: &ItemStack| {
        let mut packet = bedrock_use_item_transaction(slot, stack, 0);
        if let TransactionData::UseItem(data) = &mut packet.transaction_data {
            data.item_in_hand_network_id = Some(stack.uid);
        }
        client.handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
    };
    let outcome = || {
        let pigs = world
            .entities
            .load()
            .iter()
            .filter(|e| e.get_entity().entity_type == &EntityType::PIG)
            .count();
        (
            pigs,
            player.inventory().held_item().item_count,
            player.get_stat(StatisticCategory::Used, i32::from(eggs.item.id)),
        )
    };
    click(1, &eggs);
    click(0, &eggs.copy_with_count(3));
    assert_eq!(outcome(), (0, 3, 0));
    platform.set_block_absolute_y(8, 63, 8, Block::VAULT.default_state.id);
    click(0, &eggs);
    assert_eq!(outcome(), (1, 2, 1));
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn removing_boat_passenger_preserves_counted_mob_cap() -> TestResult {
    use super::natural_spawner::SpawnState;
    use crate::entity::passive::cow::CowEntity;

    let folder = tempfile::tempdir()?;
    let (_server, world) = vehicle_world(&folder).await?;
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_BOAT,
    )));
    let cow = || CowEntity::new(Entity::new(world.clone(), CENTER, &EntityType::COW));
    let free = cow();
    let passenger = cow();
    assert!(world.add_entity_silent(boat.clone()));
    assert!(world.add_entity_silent(free.clone()));
    assert!(world.add_entity_silent(passenger.clone()));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), passenger.clone())
    );
    let category = EntityType::COW.category;
    let chunks = (289 + category.max - 1) / category.max;
    world.refresh_spawn_state(|| SpawnState::new(chunks, &world.entities, &world));
    let available = || {
        world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    };
    assert!(!available());
    world.remove_entity(passenger.as_ref());
    assert!(!available());
    assert!(boat.get_entity().add_passenger(boat.clone(), free.clone()));
    world.remove_entity(free.as_ref());
    assert!(available());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_bedrock_prediction_preserves_live_spawn_egg() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_protocol::bedrock::server::inventory_transaction::{
        LegacySetItemSlot, TransactionData,
    };
    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world).set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    let (player, _packets) = bedrock_rider(&server, &world, "EggPred").await?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let eggs = ItemStack::new(2, &Item::PIG_SPAWN_EGG);
    player.inventory().set_held_item(eggs.clone());
    let click = |stack: &ItemStack, prediction| {
        let mut packet = bedrock_use_item_transaction(0, stack, 0);
        packet.legacy_request_id = (-5).into();
        packet.legacy_set_item_slots.push(LegacySetItemSlot {
            container_id: 28,
            slots: vec![0],
        });
        if let TransactionData::UseItem(data) = &mut packet.transaction_data {
            data.client_prediction = prediction;
            data.item_in_hand_network_id = Some(stack.uid);
        }
        client.handle_inventory_action(
            &player,
            packet,
            &mut crate::world::PacketRegions::default(),
        );
    };
    let before = world.entities.load().len();
    click(&ItemStack::new(1, &Item::STICK), 1);
    let held = player.inventory().held_item();
    assert_eq!(
        (held.uid, held.item_count, world.entities.load().len()),
        (eggs.uid, 2, before)
    );

    // A valid source remains server-owned even without a client prediction.
    for prediction in [0, 1] {
        let held = player.inventory().held_item();
        click(&held, prediction);
        assert_eq!(
            player.inventory().held_item().item_count,
            held.item_count - 1
        );
        let entities = world.entities.load();
        assert_eq!(
            entities
                .iter()
                .filter(|e| e.get_entity().entity_type == &EntityType::PIG)
                .count(),
            usize::from(3 - held.item_count)
        );
        assert!(
            entities
                .iter()
                .all(|e| e.get_entity().entity_type != &EntityType::ITEM)
        );
    }
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_egg_air_use_counts_only_a_successful_fluid_hit() -> TestResult {
    use pumpkin_data::{item::Item, item_stack::ItemStack, statistic::StatisticCategory};
    use pumpkin_protocol::java::server::play::SUseItem;

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    let chunk = boat_placement_platform(&world);
    let (java, _peer) = java_rider(&server, &world, "EggFluidJ")?;
    let (bedrock, _packets) = bedrock_rider(&server, &world, "EggFluidB").await?;
    for player in [&java, &bedrock] {
        player.get_entity().set_pos(Vector3::new(8.5, 64.0, 8.5));
        player.get_entity().set_rotation(0.0, 90.0);
        player
            .inventory()
            .set_held_item(ItemStack::new(2, &Item::PIG_SPAWN_EGG));
        let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::PIG_SPAWN_EGG.id));
        for (block, expected) in [(&Block::STONE, 0), (&Block::WATER, 1)] {
            chunk.set_block_absolute_y(8, 63, 8, block.default_state.id);
            if let Some(client) = player.client.java() {
                client.handle_use_item(
                    player,
                    &SUseItem {
                        hand: 0.into(),
                        sequence: 1.into(),
                        yaw: 0.0,
                        pitch: 90.0,
                    },
                    &server,
                );
            } else {
                bedrock_boat_interaction(player, 0, &player.inventory().held_item(), 1)?;
            }
            assert_eq!(uses(), expected);
            assert_eq!(
                i32::from(player.inventory().held_item().item_count),
                2 - expected
            );
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_egg_selected_by_stat_listener_counts_only_successful_spawn() -> TestResult {
    use crate::plugin::api::events::{
        entity::creature_spawn::CreatureSpawnEvent,
        player::player_statistic_increment::PlayerStatisticIncrementEvent,
    };
    use pumpkin_data::{
        BlockDirection, item::Item, item_stack::ItemStack, statistic::StatisticCategory,
    };
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_util::math::position::BlockPos;

    struct SelectEgg;
    impl EventRwHandler<PlayerStatisticIncrementEvent> for SelectEgg {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            if event.statistic_id == format!("Used:{}", Item::STICK.id) {
                event.player.inventory().set_selected_slot(1);
            }
            Box::pin(std::future::ready(()))
        }
    }
    struct CancelFirst(AtomicBool);
    impl EventRwHandler<CreatureSpawnEvent> for CancelFirst {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut CreatureSpawnEvent,
        ) -> BoxFuture<'a, ()> {
            if self.0.swap(false, Ordering::Relaxed) {
                event.cancelled = true;
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&folder).await?;
    boat_placement_platform(&world);
    let (player, _peer) = java_rider(&server, &world, "SwitchEgg")?;
    player.get_entity().set_pos(BOAT_PLACEMENT_OFFSET);
    let client = player.client.java().ok_or("Java client")?;
    player
        .inventory()
        .set_slot(0, ItemStack::new(1, &Item::STICK));
    player
        .inventory()
        .set_slot(1, ItemStack::new(2, &Item::PIG_SPAWN_EGG));
    server
        .plugin_manager
        .register_blocking(Arc::new(SelectEgg), EventPriority::Normal, None);
    server.plugin_manager.register_blocking(
        Arc::new(CancelFirst(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    for expected in [0, 1] {
        player.inventory().set_selected_slot(0);
        client.handle_use_item_on(
            &player,
            &SUseItemOn {
                hand: 0.into(),
                position: BlockPos::new(8, 63, 8),
                face: i32::from(BlockDirection::Up.to_index()).into(),
                cursor_pos: Vector3::new(0.5, 1.0, 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence: (expected + 1).into(),
            },
            &server,
        )?;
        let pigs = world
            .entities
            .load()
            .iter()
            .filter(|e| e.get_entity().entity_type == &EntityType::PIG)
            .count();
        assert_eq!(player.inventory().get_selected_slot(), 1);
        assert_eq!(
            i32::from(player.inventory().held_item().item_count),
            2 - expected
        );
        assert_eq!(i32::try_from(pigs)?, expected);
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::PIG_SPAWN_EGG.id)),
            expected
        );
    }
    world.level.shutdown().await;
    Ok(())
}
