#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_protocol::java::client::play::CMoveVehicle;

/// Vanilla `handleMoveVehicle` rejects a move beyond this much squared distance over the expected one.
const MOVED_TOO_QUICKLY_VEHICLE_THRESHOLD_SQ: f64 = 100.0;

impl JavaClient {
    #[expect(clippy::too_many_lines)]
    pub fn handle_move_vehicle(
        &self,
        player: &Arc<Player>,
        packet: &SMoveVehicle,
        server: &Server,
        regions: &mut crate::world::PacketRegions<'_>,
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

        let pos = Player::clamp_client_position(Vector3::new(packet.x, packet.y, packet.z));
        let vehicle_entity = vehicle.get_entity();
        let old_pos = vehicle_entity.pos.load();
        let moved_dist = self
            .vehicle_first_good_pos
            .load()
            .squared_distance_to_vec(&pos);
        let expected_dist = vehicle_entity.velocity.load().length_squared();
        if moved_dist - expected_dist > MOVED_TOO_QUICKLY_VEHICLE_THRESHOLD_SQ {
            warn!(
                "{} (vehicle of {}) moved too quickly!",
                vehicle_entity.entity_type.resource_name, player.gameprofile.name
            );
            self.send_vehicle_position(vehicle_entity);
            return;
        }
        if !regions.block(BlockPos::floored_v(pos)) {
            return;
        }
        let last_pos = entity.pos.load();
        let old_y = old_pos.y;
        vehicle_entity.set_pos(pos);
        // Vanilla `handlePlayerKnownMovement`: the driver moves as its vehicle did.
        entity.movement.store(pos - old_pos);
        vehicle_entity.set_rotation(packet.yaw, packet.pitch);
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

    /// Vanilla `ClientboundMoveVehiclePacket.fromEntity`.
    fn send_vehicle_position(&self, vehicle: &crate::entity::Entity) {
        let pos = vehicle.pos.load();
        let packet = CMoveVehicle::new(
            pos.x,
            pos.y,
            pos.z,
            vehicle.yaw.load(),
            vehicle.pitch.load(),
        );
        if let Ok(data) = self.serialize_packet(&packet) {
            self.try_enqueue_packet_data(data);
        }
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
