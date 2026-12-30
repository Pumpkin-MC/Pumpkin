use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, fluid::Fluid, tag, translation};
use pumpkin_protocol::java::client::play::CMoveVehicle;
use pumpkin_protocol::java::server::play::SMoveVehicle;
use pumpkin_util::math::{
    boundingbox::BoundingBox, position::BlockPos, vector3::Vector3, wrap_degrees,
};
use pumpkin_util::text::TextComponent;

use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::{EntityBase, position_rider, position_riders};
use crate::net::DisconnectReason;
use crate::net::java::JavaClient;
use crate::plugin::api::events::vehicle::vehicle_move::VehicleMoveEvent;
use crate::server::Server;
use crate::world::chunker;

/// Vanilla `handleMoveVehicle` rejects a move beyond this much squared distance over the expected one.
const MOVED_TOO_QUICKLY_VEHICLE_THRESHOLD_SQ: f64 = 100.0;

#[derive(Clone, Copy)]
pub(in crate::net::java) struct VehicleMovement {
    root_id: i32,
    rider_revision: u64,
    teleport_id: i32,
    first_good: Vector3<f64>,
    last_good: Vector3<f64>,
    last_rider_position: Option<(u64, Vector3<f64>)>,
    floating: bool,
    floating_ticks: i32,
}

impl VehicleMovement {
    fn is_current(&self, player: &Player, root_id: i32) -> bool {
        self.root_id == root_id
            && self.rider_revision == player.get_entity().riding_revision()
            && self.teleport_id == player.teleport_id_count.load(Ordering::Acquire)
    }
}

fn root_vehicle(player: &Player) -> Option<Arc<dyn EntityBase>> {
    player.get_entity().get_root_vehicle().filter(|root| {
        let entity = root.get_entity();
        !entity.is_removed() && Arc::ptr_eq(&entity.world.load(), &player.world())
    })
}

fn controls(player: &Player, root: &dyn EntityBase) -> bool {
    root.get_controlling_passenger()
        .is_some_and(|rider| rider.get_entity().entity_id == player.get_entity().entity_id)
}

fn correct_vehicle(client: &JavaClient, player: &Arc<Player>, vehicle: &dyn EntityBase) -> bool {
    use pumpkin_protocol::{packet::MultiVersionJavaPacket, ser::NetworkReadExt};

    let entity = vehicle.get_entity();
    let pos = entity.pos.load();
    let yaw = entity.yaw.load();
    let pitch = entity.pitch.load();
    let rider = player.get_entity();
    let revision = rider.riding_revision();
    let teleport = player.teleport_id_count.load(Ordering::Acquire);
    let Ok(data) = client.serialize_packet(&CMoveVehicle::new(pos.x, pos.y, pos.z, yaw, pitch))
    else {
        return false;
    };
    // The packet has no entity ID. The client applies it to its current root.
    if !root_vehicle(player).is_some_and(|root| std::ptr::eq(root.get_entity(), entity)) {
        return false;
    }
    let awaiting = player
        .awaiting_teleport
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root_id = entity.entity_id;
    let current = move |player: &Player, entity: &crate::entity::Entity| {
        entity.entity_id == root_id
            && player.teleport_id_count.load(Ordering::Acquire) == teleport
            && player.get_entity().riding_revision() == revision
            && entity.pos.load() == pos
            && entity.yaw.load().to_bits() == yaw.to_bits()
            && entity.pitch.load().to_bits() == pitch.to_bits()
    };
    if awaiting.is_none() && current(player, entity) {
        let player = Arc::downgrade(player);
        let version = client.version.load();
        client.try_enqueue_projected(data, move |frames| {
            // A listener can switch mounts and replay this correction as an extra.
            if let Some(player) = player.upgrade()
                && let Some(root) = root_vehicle(&player)
                && current(&player, root.get_entity())
            {
                return;
            }
            frames.packet = None;
            if version != pumpkin_data::packet::CURRENT_MC_VERSION {
                // A translated extra need not retain the native correction ID.
                frames.extras.clear();
                return;
            }
            frames.extras.retain(|frame| {
                !frame
                    .as_ref()
                    .get_var_int()
                    .is_ok_and(|id| id.0 == CMoveVehicle::to_id(version))
            });
        })
    } else {
        false
    }
}

impl JavaClient {
    /// Capture the authority and position baseline before this world's packet queues are drained.
    pub(crate) fn prepare_vehicle_movement(&self, player: &Player) -> bool {
        let state = root_vehicle(player)
            .filter(|root| controls(player, root.as_ref()))
            .map(|root| {
                let entity = root.get_entity();
                let pos = entity.pos.load();
                let previous = self
                    .vehicle_movement
                    .load()
                    .filter(|state| state.is_current(player, entity.entity_id));
                VehicleMovement {
                    root_id: entity.entity_id,
                    rider_revision: player.get_entity().riding_revision(),
                    teleport_id: player.teleport_id_count.load(Ordering::Acquire),
                    first_good: pos,
                    last_good: pos,
                    last_rider_position: None,
                    floating: previous.is_some_and(|state| state.floating),
                    floating_ticks: previous.map_or(0, |state| state.floating_ticks),
                }
            });
        self.vehicle_movement.store(state);
        state.is_some()
    }

    /// Vanilla samples flight permission and vehicle flags on accepted moves only.
    pub(crate) fn tick_vehicle_floating(&self, player: &Player) {
        let Some(mut state) = self.vehicle_movement.load() else {
            return;
        };
        let kick = if state.floating
            && let Some(root) = root_vehicle(player)
            && state.is_current(player, root.get_entity().entity_id)
            && controls(player, root.as_ref())
        {
            state.floating_ticks = state.floating_ticks.saturating_add(1);
            state.floating_ticks > Player::get_maximum_flying_ticks(root.as_ref())
        } else {
            state.floating = false;
            false
        };
        if !state.floating || kick {
            state.floating = false;
            state.floating_ticks = 0;
        }
        self.vehicle_movement.store(Some(state));
        if kick {
            player.kick(
                DisconnectReason::Kicked,
                &TextComponent::translate(translation::java::MULTIPLAYER_DISCONNECT_FLYING, []),
            );
        }
    }

    /// Keep a sample for this attachment until the world recording it finishes its tick.
    pub(crate) fn watch_vehicle_ride_end(
        &self,
        attachment: u64,
    ) -> Arc<std::sync::OnceLock<Vector3<f64>>> {
        let mut endpoints = self
            .vehicle_ride_endpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        endpoints.retain(|_, endpoint| endpoint.strong_count() > 0);
        if let Some(endpoint) = endpoints
            .get(&attachment)
            .and_then(std::sync::Weak::upgrade)
        {
            return endpoint;
        }
        let endpoint = Arc::default();
        endpoints.insert(attachment, Arc::downgrade(&endpoint));
        endpoint
    }

    pub(crate) fn record_vehicle_ride_end(&self, attachment: u64, position: Vector3<f64>) {
        let endpoint = self
            .vehicle_ride_endpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&attachment);
        if let Some(endpoint) = endpoint.and_then(|endpoint| endpoint.upgrade()) {
            let _ = endpoint.set(position);
        }
    }

    pub(crate) fn last_vehicle_rider_position(&self, attachment: u64) -> Option<Vector3<f64>> {
        let (revision, position) = self.vehicle_movement.load()?.last_rider_position?;
        (revision == attachment).then_some(position)
    }

    pub fn handle_move_vehicle(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: &SMoveVehicle,
        regions: &mut crate::world::PacketRegions<'_>,
    ) {
        if packet.x.is_nan()
            || packet.y.is_nan()
            || packet.z.is_nan()
            || !packet.yaw.is_finite()
            || !packet.pitch.is_finite()
        {
            self.try_kick(&TextComponent::translate(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_VEHICLE_MOVEMENT,
                [],
            ));
            return;
        }
        if !player.has_client_loaded()
            || player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
        {
            return;
        }
        let Some(root) = root_vehicle(player) else {
            player.entered_lava_pos.store(None);
            return;
        };
        let vehicle = root.get_entity();
        if !controls(player, root.as_ref()) {
            let tick = player.tick_counter.load(Ordering::Relaxed);
            let sent_at = self.vehicle_correction_tick.load(Ordering::Relaxed);
            let requested = Vector3::new(packet.x, packet.y, packet.z);
            if (tick.wrapping_sub(sent_at) > 20
                || (vehicle.pos.load() - requested).length_squared() > 1.0)
                && correct_vehicle(self, player, root.as_ref())
            {
                self.vehicle_correction_tick.store(tick, Ordering::Relaxed);
            }
            return;
        }
        let Some(mut state) = self
            .vehicle_movement
            .load()
            .filter(|state| state.is_current(player, vehicle.entity_id))
        else {
            return;
        };
        let vehicle_pos = vehicle.pos.load();
        if vehicle_pos != state.last_good {
            state.first_good = vehicle_pos;
            state.last_good = vehicle_pos;
            state.floating = false;
            state.floating_ticks = 0;
            self.vehicle_movement.store(Some(state));
        }
        let proposed = Player::clamp_client_position(Vector3::new(packet.x, packet.y, packet.z));
        let too_fast = |target: Vector3<f64>| {
            (target - state.first_good).length_squared() - vehicle.velocity.load().length_squared()
                > MOVED_TOO_QUICKLY_VEHICLE_THRESHOLD_SQ
        };
        if player.is_movement_locked() {
            // The stock client echoes its prediction unchanged inside this tolerance.
            const CLIENT_SNAP_DISTANCE: f32 = 1.0e-5;
            if (proposed - vehicle.pos.load()).length() > f64::from(CLIENT_SNAP_DISTANCE) {
                correct_vehicle(self, player, root.as_ref());
            }
            return;
        }
        if too_fast(proposed) {
            tracing::warn!(
                "{} (vehicle of {}) moved too quickly!",
                vehicle.entity_type.resource_name,
                player.gameprofile.name
            );
            correct_vehicle(self, player, root.as_ref());
            return;
        }

        if !regions.movement(proposed) {
            return;
        }
        let old_pos = vehicle.pos.load();
        let Some(target) =
            vehicle_move_destination(player, server, root.as_ref(), old_pos, proposed)
                .filter(|&target| !too_fast(target))
        else {
            if !vehicle.is_removed() && controls(player, root.as_ref()) {
                correct_vehicle(self, player, root.as_ref());
            }
            return;
        };

        // The listener has already fired. Do not retry its side effects if
        // it redirected the vehicle outside this turn's reserved regions.
        if target != proposed && !player.world().permits_plugin_teleport(target) {
            correct_vehicle(self, player, root.as_ref());
            return;
        }
        self.apply_vehicle_move(player, server, root.as_ref(), state, target, packet);
    }

    fn apply_vehicle_move(
        &self,
        player: &Arc<Player>,
        server: &Server,
        root: &dyn EntityBase,
        mut state: VehicleMovement,
        target: Vector3<f64>,
        packet: &SMoveVehicle,
    ) {
        let vehicle = root.get_entity();
        let old_pos = vehicle.pos.load();
        let requested = target - state.last_good;
        let motion = vehicle.apply_stuck_speed_multiplier(requested);
        let collision = vehicle.project_movement(motion, root);
        let bounds = vehicle.bounding_box.load();
        let world = vehicle.world.load_full();
        let epoch = vehicle.vehicle_motion_epoch();
        let records_contact = root.vehicle_contact_tick_reach().is_some();
        let no_physics = vehicle.no_physics.load(Ordering::Relaxed);

        let was_supported = vehicle.vertical_collision_below.load(Ordering::Relaxed);
        if root
            .get_living_entity()
            .is_some_and(LivingEntity::on_climbable)
            || (vehicle.fall_distance.load() > 0.0
                && clips_fall_resetting_block(&world, old_pos, collision.movement))
        {
            vehicle.fall_distance.store(0.0);
        }
        vehicle.apply_client_vehicle_collision(motion, &collision);
        if no_physics
            || !records_contact
            || vehicle.record_vehicle_movement(old_pos, collision.movement, motion)
        {
            vehicle.set_pos(old_pos + collision.movement);
        }
        let resolved = vehicle.pos.load();
        if !no_physics {
            let attachment = player.get_entity().riding_revision();
            vehicle.emit_client_movement(root, collision.movement);
            if vehicle.is_removed()
                || vehicle.pos.load() != resolved
                || vehicle.vehicle_motion_epoch() != epoch
                || !Arc::ptr_eq(&world, &vehicle.world.load())
                || player.get_entity().riding_revision() != attachment
                || !controls(player, root)
            {
                return;
            }
            let factor = f64::from(root.get_block_speed_factor());
            let velocity = vehicle.velocity.load();
            vehicle
                .velocity
                .store(velocity.multiply(factor, 1.0, factor));
        }
        // Java's vertical-discrepancy condition makes that term zero for every real value.
        let moved_wrongly = (target - resolved).horizontal_length_squared() > 0.0625;
        let rejected = (moved_wrongly && world.no_vehicle_collision(root, bounds))
            || world.has_new_vehicle_collision(root, bounds, target - old_pos);
        vehicle.set_rotation(wrap_degrees(packet.yaw), wrap_degrees(packet.pitch));
        if rejected {
            vehicle.set_pos(old_pos);
            if records_contact {
                vehicle.discard_last_vehicle_movement();
            }
            correct_vehicle(self, player, root);
            return;
        }

        let delta = target - old_pos;
        vehicle.set_pos(target);
        vehicle.set_vehicle_packet_ground(root, packet.on_ground, delta);
        root.check_fall_damage(root, delta.y, packet.on_ground);
        if vehicle.is_removed()
            || vehicle.pos.load() != target
            || vehicle.vehicle_motion_epoch() != epoch
            || !Arc::ptr_eq(&world, &vehicle.world.load())
            || !state.is_current(player, vehicle.entity_id)
            || !controls(player, root)
        {
            return;
        }
        if !vehicle.is_boat_or_minecart() {
            position_riders(root);
        }
        if player
            .get_entity()
            .get_vehicle()
            .is_some_and(|mount| mount.get_entity().entity_id == vehicle.entity_id)
        {
            if vehicle.is_boat_or_minecart() {
                position_rider(root, player.as_ref());
            }
            let rider = player.get_entity();
            state.last_rider_position = Some((rider.riding_revision(), rider.pos.load()));
        }
        state.last_good = target;
        state.floating = state.is_current(player, vehicle.entity_id)
            && requested.y >= -0.03125
            && !was_supported
            && !root.is_flying_vehicle()
            && !vehicle.has_no_gravity()
            && !server
                .management_hub
                .settings
                .allow_flight
                .load(Ordering::Relaxed)
            && world.no_blocks_around(root, vehicle.bounding_box.load());
        self.vehicle_movement.store(Some(state));
        self.commit_vehicle_rider_move(player, root, &state, delta);
    }

    fn commit_vehicle_rider_move(
        &self,
        player: &Arc<Player>,
        root: &dyn EntityBase,
        state: &VehicleMovement,
        delta: Vector3<f64>,
    ) {
        if delta.length_squared() > f64::from(1.0e-5f32) {
            player.update_last_action_time();
        }
        player.get_entity().movement.store(delta);
        self.received_movement_this_tick
            .store(true, Ordering::Relaxed);
        check_ride_in_lava(player, root, state.last_good, state.rider_revision);
        chunker::update_position(player);
    }
}

fn vehicle_move_destination(
    player: &Player,
    server: &Arc<Server>,
    root: &dyn EntityBase,
    from: Vector3<f64>,
    to: Vector3<f64>,
) -> Option<Vector3<f64>> {
    if from == to || !server.plugin_manager.has_handlers::<VehicleMoveEvent>() {
        return Some(to);
    }
    let rider = player.get_entity();
    let vehicle = root.get_entity();
    let world = vehicle.world.load_full();
    let epoch = vehicle.vehicle_motion_epoch();
    let revision = rider.riding_revision();
    let teleport_id = player.teleport_id_count.load(Ordering::Acquire);
    let event = VehicleMoveEvent::new(vehicle.entity_id, from, to);
    let event = server.plugin_manager.fire_blocking(server, event);
    let valid = !event.cancelled
        && !player.is_movement_locked()
        && event.to.x.is_finite()
        && event.to.y.is_finite()
        && event.to.z.is_finite()
        && rider.riding_revision() == revision
        && player.teleport_id_count.load(Ordering::Acquire) == teleport_id
        && !vehicle.is_removed()
        && vehicle.pos.load() == from
        && vehicle.vehicle_motion_epoch() == epoch
        && Arc::ptr_eq(&world, &player.world())
        && Arc::ptr_eq(&world, &vehicle.world.load())
        && controls(player, root);
    valid.then(|| Player::clamp_client_position(event.to))
}

fn check_ride_in_lava(
    player: &Player,
    vehicle: &dyn EntityBase,
    pos: Vector3<f64>,
    riding_revision: u64,
) {
    if player.get_entity().riding_revision() != riding_revision {
        return;
    }
    let world = player.world();
    let vehicle_pos = pos.to_block_pos();
    let below = BlockPos::new(vehicle_pos.0.x, vehicle_pos.0.y - 1, vehicle_pos.0.z);
    if world.get_block(&vehicle_pos) != &Block::LAVA && world.get_block(&below) != &Block::LAVA {
        player.entered_lava_pos.store(None);
        return;
    }
    let start = player
        .entered_lava_pos
        .load()
        .filter(|(revision, _)| *revision == riding_revision)
        .map_or(pos, |(_, start)| start);
    player
        .entered_lava_pos
        .store(Some((riding_revision, start)));
    player.trigger_advancement(AdvancementTrigger::RideEntityInLava {
        distance_horizontal: (pos - start).horizontal_length(),
        dimension: world.dimension.minecraft_name.to_string(),
        vehicle_type: Some(format!(
            "minecraft:{}",
            vehicle.get_entity().entity_type.resource_name
        )),
    });
}

fn clips_fall_resetting_block(
    world: &crate::world::World,
    from: Vector3<f64>,
    movement: Vector3<f64>,
) -> bool {
    let length = movement.length();
    if length < 1.0 {
        return false;
    }
    let ray = movement * (length.min(8.0) / length);
    let to = from + ray;
    let area = BoundingBox::new(
        Vector3::new(from.x.min(to.x), from.y.min(to.y), from.z.min(to.z)),
        Vector3::new(from.x.max(to.x), from.y.max(to.y), from.z.max(to.z)),
    );
    BlockPos::iterate(area.min_block_pos(), area.max_block_pos()).any(|pos| {
        let block_box = BoundingBox::from_block(&pos);
        if world
            .get_block(&pos)
            .has_tag(&tag::Block::MINECRAFT_FALL_DAMAGE_RESETTING)
            && block_box.ray_intersection(from, ray).is_some()
        {
            return true;
        }
        let (fluid, state) = world.get_fluid_and_fluid_state(&pos);
        if !fluid.matches_type(&Fluid::WATER) {
            return false;
        }
        let max = Vector3::new(
            block_box.max.x,
            block_box.min.y + f64::from(world.get_fluid_height(&pos, fluid, &state)),
            block_box.max.z,
        );
        BoundingBox::new(block_box.min, max)
            .ray_intersection(from, ray)
            .is_some()
    })
}

#[cfg(test)]
mod tests {
    use pumpkin_data::entity::EntityType;
    use pumpkin_protocol::java::server::play::SConfirmTeleport;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    use super::*;
    use crate::entity::{Entity, vehicle::boat::AbstractBoat};
    use crate::world::vehicle_tests::{CENTER, TestResult, java_rider, vehicle_world};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_queued_passenger_corrections_advance_the_throttle() -> TestResult {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let (driver, _driver_peer) = java_rider(&server, &world, "Driver")?;
        let (rider, _peer) = java_rider(&server, &world, "Passenger")?;
        let boat = crate::world::vehicle_tests::mounted_java_boat(&world, &driver, CENTER);
        boat.get_entity()
            .add_passenger_silently(boat.clone(), rider.clone());
        assert!(controls(&driver, boat.as_ref()));
        assert!(!controls(&rider, boat.as_ref()));
        let client = rider.client.java().ok_or("Missing Java client")?;
        let packet = SMoveVehicle {
            x: CENTER.x,
            y: CENTER.y,
            z: CENTER.z,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        };
        rider.tick_counter.store(21, Ordering::Relaxed);
        client.handle_move_vehicle(
            &rider,
            &server,
            &packet,
            &mut crate::world::PacketRegions::default(),
        );
        assert_eq!(client.vehicle_correction_tick.load(Ordering::Relaxed), 21);

        // A failed Java enqueue closes the connection.
        client.close();
        rider.tick_counter.store(42, Ordering::Relaxed);
        client.handle_move_vehicle(
            &rider,
            &server,
            &packet,
            &mut crate::world::PacketRegions::default(),
        );
        assert_eq!(client.vehicle_correction_tick.load(Ordering::Relaxed), 21);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_remount_starts_a_new_lava_distance_sample() -> TestResult {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let chunk = ChunkData::empty_sync(0, 0);
        for x in [8, 9] {
            chunk.set_block_absolute_y(x, 63, 8, Block::LAVA.default_state.id);
        }
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        assert_eq!(world.get_block(&BlockPos::new(8, 63, 8)), &Block::LAVA);
        assert_eq!(world.get_block(&BlockPos::new(9, 63, 8)), &Block::LAVA);
        let (player, _peer) = java_rider(&server, &world, "Rider")?;
        let start = CENTER.add_raw(-0.25, 0.0, -0.25);
        let boat = Arc::new(AbstractBoat::new(Entity::new(
            world.clone(),
            start,
            &EntityType::OAK_BOAT,
        )));
        let boat_entity = boat.get_entity();
        let rider = player.get_entity();
        let client = player.client.java().ok_or("Missing Java client")?;
        let prepare_mount = || -> TestResult {
            let (teleport_id, position) = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .ok_or("Mount did not send a seat correction")?;
            client.handle_confirm_teleport(
                &player,
                &SConfirmTeleport {
                    teleport_id,
                    position,
                    yaw: 0.0,
                    pitch: 0.0,
                },
            );
            assert!(client.prepare_vehicle_movement(&player));
            Ok(())
        };
        let move_vehicle = |target: Vector3<f64>| {
            client.handle_move_vehicle(
                &player,
                &server,
                &SMoveVehicle {
                    x: target.x,
                    y: target.y,
                    z: target.z,
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: false,
                },
                &mut crate::world::PacketRegions::default(),
            );
            assert_eq!(boat_entity.pos.load(), target);
        };

        assert!(boat_entity.add_passenger_forced(boat.clone(), player.clone()));
        prepare_mount()?;
        let first = rider.riding_revision();
        let next_position = start.add_raw(1.0, 0.0, 0.0);
        move_vehicle(start);
        move_vehicle(next_position);
        assert_eq!(player.entered_lava_pos.load(), Some((first, start)));

        boat_entity.remove_passenger_before_teleport(rider.entity_id);
        assert!(!rider.has_vehicle());
        assert!(boat_entity.add_passenger_forced(boat.clone(), player.clone()));
        prepare_mount()?;
        let second = rider.riding_revision();
        assert_ne!(first, second);
        move_vehicle(next_position);
        assert_eq!(
            player.entered_lava_pos.load(),
            Some((second, next_position))
        );

        world.level.shutdown().await;
        Ok(())
    }
}
