use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::{Block, entity::EntityType};
use pumpkin_protocol::bedrock::server::player_auth_input::{InputData, SPlayerAuthInput};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::ChunkData;

use crate::{
    entity::{
        Entity, EntityBase,
        passive::pig::PigEntity,
        vehicle::boat::{BEDROCK_BOAT_YAW_OFFSET, BoatEntity},
    },
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::{
            player::player_interact_event::PlayerInteractEvent,
            vehicle::vehicle_move::VehicleMoveEvent,
        },
    },
    server::Server,
};

use super::{
    World,
    vehicle_tests::{
        BedrockQueue, CENTER, TestResult, assert_mounted, bedrock_links, bedrock_rider, java_rider,
        queue_vehicle_position, vehicle_world,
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

fn boat_prediction_input(
    boat: &BoatEntity,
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
        position: boat.bedrock_pos().to_f32_lossy(),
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
        vehicle_unique_id: Some(VarLong(i64::from(boat.get_entity().entity_id))),
        analog_move: Vector2::default(),
        camera_orientation: Vector3::default(),
        raw_move: Vector2::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_driver_input_updates_the_hull() -> TestResult {
    use pumpkin_data::{
        meta_data_type::MetaDataType, packet::CURRENT_MC_VERSION, tracked_data::boat,
    };

    let directory = tempfile::tempdir()?;
    let (server, world) = vehicle_world(&directory).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    for x in 5..=11 {
        for z in 5..=11 {
            chunk.set_block_absolute_y(x, 63, z, Block::STONE.default_state.id);
            chunk.set_block_absolute_y(x, 64, z, Block::WATER.default_state.id);
        }
    }
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (driver, mut packets) = bedrock_rider(&server, &world, "Notch").await?;
    let client = driver.client.bedrock().ok_or("Missing Bedrock client")?;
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
    let input = |tick, direction| boat_prediction_input(&boat, tick, direction);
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
    assert!((hull.pos.load().x - 8.433175).abs() < 0.0001);
    assert!((hull.pos.load().z - start.z).abs() < 0.0001);
    assert_eq!(hull.yaw.load().to_bits(), 90.0f32.to_bits());
    client.handle_player_auth_input(&driver, input(2, Some(InputData::Right)), &server);
    client.handle_player_auth_input(&driver, input(1, Some(InputData::Left)), &server);
    boat.tick(boat.as_ref(), &server);
    assert!(hull.yaw.load() > 90.0, "fresh right input should win");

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
    use crate::{entity::player::Player, plugin::api::events::server::packet::PacketSentEvent};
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
                    hull.add_passenger(self.boat.clone(), self.driver.clone());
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
async fn boat_ejects_after_sixty_consecutive_submerged_ticks() -> TestResult {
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
    entity.add_passenger(boat.clone(), rider.clone());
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
    boat.tick(boat.as_ref(), &server);
    assert!(!rider.get_entity().has_vehicle());
    assert!(!entity.has_passengers());
    world.level.shutdown().await;
    Ok(())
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
    assert!(boat.interact(&driver, &mut ItemStack::EMPTY.clone()));
    let client = driver.client.java().ok_or("Missing Java client")?;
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
    World::process_player_packets(&world.players.load());
    assert_eq!(hull.pos.load(), destination);

    hull.remove_passenger(pig_id);
    let (second_player, _peer) = java_rider(&server, &world, "deadmau5")?;
    second_player.get_entity().set_pos(destination);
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
    client.handle_inventory_action(&player, packet);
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
async fn boat_placement_rejects_a_water_target_removed_during_spawn() -> TestResult {
    check_boat_spawn_revalidation(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_placement_rejects_an_eye_obstruction_added_during_spawn() -> TestResult {
    check_boat_spawn_revalidation(true).await
}

fn boat_placement_platform(world: &World) {
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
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

fn bedrock_boat_click(
    player: &Arc<crate::entity::player::Player>,
    slot: i32,
    stack: &pumpkin_data::item_stack::ItemStack,
) -> TestResult {
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    client.handle_inventory_action(player, bedrock_use_item_transaction(slot, stack, 1));
    Ok(())
}

fn bedrock_use_item_transaction(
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
    packets: &mut super::vehicle_tests::BedrockQueue,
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

const BOAT_PLACEMENT_OFFSET: Vector3<f64> = Vector3::new(8.9, 64.0, 7.0);

async fn read_vehicle_passenger_updates(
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
        packet::MultiVersionJavaPacket,
        ser::NetworkReadExt,
    };

    use pumpkin_data::packet::CURRENT_MC_VERSION;

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut lists = Vec::new();
        let mut placement = None;
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                assert_eq!(payload.get_i64_be()?, 73);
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
