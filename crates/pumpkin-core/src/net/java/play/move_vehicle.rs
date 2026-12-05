#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    #[expect(
        clippy::too_many_lines,
        reason = "Vehicle packets combine validation, plugin corrections and rider synchronization"
    )]
    pub fn handle_move_vehicle(
        &self,
        player: &Arc<Player>,
        packet: &SMoveVehicle,
        server: &Server,
    ) {
        // A movement packet was received this tick — tracked for SClientTickEnd zeroing.
        self.received_movement_this_tick
            .store(true, Ordering::Relaxed);

        if !(packet.x.is_finite()
            && packet.y.is_finite()
            && packet.z.is_finite()
            && packet.yaw.is_finite()
            && packet.pitch.is_finite())
        {
            self.try_kick(&TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_VEHICLE_MOVEMENT,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_VEHICLE_MOVEMENT,
                [],
            ));
            return;
        }

        if player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return;
        }

        let entity = player.get_entity();
        let Some(vehicle) = entity.get_root_vehicle() else {
            player.entered_lava_pos.store(None);
            return;
        };

        if vehicle
            .get_controlling_passenger()
            .map(|p| p.get_entity().entity_id)
            != Some(entity.entity_id)
            || self.last_vehicle_id.load() != Some(vehicle.get_entity().entity_id)
        {
            return;
        }

        let last_pos = entity.pos.load();
        let mut pos = Vector3::new(packet.x, packet.y, packet.z);
        let vehicle_entity = vehicle.get_entity();
        let old_pos = vehicle_entity.pos.load();
        let old_y = old_pos.y;
        vehicle_entity.set_pos(pos);
        vehicle_entity.set_rotation(packet.yaw, packet.pitch);
        if let Some(vehicle) = vehicle.get_vehicle_entity() {
            let move_result = vehicle.move_vehicle(old_pos, pos);
            pos = move_result.position;
            vehicle_entity.set_pos(pos);
            if move_result.cancelled {
                vehicle_entity.velocity.store(Vector3::new(0.0, 0.0, 0.0));
                vehicle_entity.send_velocity();
            }
            if pos != Vector3::new(packet.x, packet.y, packet.z) {
                self.try_send_packet(&CMoveVehicle::new(
                    pos.x,
                    pos.y,
                    pos.z,
                    vehicle_entity.yaw.load(),
                    vehicle_entity.pitch.load(),
                ));
            }
        }
        // Vanilla `handlePlayerKnownMovement`: the driver moves as its vehicle did.
        entity.movement.store(pos - old_pos);
        vehicle_entity
            .on_ground
            .store(packet.on_ground, Ordering::Relaxed);
        vehicle_entity.emit_client_movement(vehicle.as_ref(), pos - old_pos);
        vehicle.check_fall_damage(vehicle.as_ref(), pos.y - old_y, packet.on_ground);

        let world = player.world();
        self.update_vehicle_floating(server, &world, vehicle.as_ref());

        let vehicle_pos = pos.to_block_pos();
        let check_below = BlockPos::new(vehicle_pos.0.x, vehicle_pos.0.y - 1, vehicle_pos.0.z);
        let in_lava = world.get_block(&vehicle_pos) == &pumpkin_data::Block::LAVA
            || world.get_block(&check_below) == &pumpkin_data::Block::LAVA;

        if in_lava {
            let start_pos = player.entered_lava_pos.load().unwrap_or(pos);
            if player.entered_lava_pos.load().is_none() {
                player.entered_lava_pos.store(Some(pos));
            }
            let dx = pos.x - start_pos.x;
            let dz = pos.z - start_pos.z;
            let distance_horizontal = dx.hypot(dz);
            player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::RideEntityInLava {
                    distance_horizontal,
                    dimension: world.dimension.minecraft_name.to_string(),
                    vehicle_type: Some(format!(
                        "minecraft:{}",
                        vehicle_entity.entity_type.resource_name
                    )),
                },
            );
        } else {
            player.entered_lava_pos.store(None);
        }

        crate::entity::position_riders(vehicle.as_ref());
        let passengers = vehicle_entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            if passenger.get_entity().entity_id != entity.entity_id
                && let Some(passenger) = player
                    .world()
                    .get_player_by_id(passenger.get_entity().entity_id)
            {
                chunker::update_position(&passenger);
            }
        }
        let new_pos = entity.pos.load();
        let distance = last_pos.squared_distance_to_vec(&new_pos).sqrt();
        let cm = (distance * 100.0).round() as i32;
        if cm > 0 {
            let stat = player.get_movement_statistic();
            player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Custom,
                stat as i32,
                cm,
            );
        }
        chunker::update_position(player);
    }

    fn update_vehicle_floating(
        &self,
        server: &Server,
        world: &World,
        vehicle: &dyn crate::entity::EntityBase,
    ) {
        let allow_flight = server
            .management_hub
            .settings
            .allow_flight
            .load(Ordering::Relaxed);
        let vehicle_entity = vehicle.get_entity();
        let floating = !allow_flight
            && !vehicle.is_flying_vehicle()
            && !vehicle_entity.has_no_gravity()
            && world.no_blocks_around(vehicle, vehicle_entity.bounding_box.load());
        self.client_vehicle_is_floating
            .store(floating, Ordering::Relaxed);
    }
}
