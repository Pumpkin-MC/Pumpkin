use core::f32;
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering},
};

use pumpkin_data::{damage::DamageType, entity::EntityType};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{
    boundingbox::BoundingBox,
    vector3::{Axis, Vector3},
};

use crate::{
    block::blocks::bubble_column::SURFACE_UPWARD_ACCELERATION,
    server::Server,
    world::{
        World,
        entity_islands::{self, AuditedReach},
    },
};

use super::{Entity, EntityBase, living::LivingEntity, player::Player, weak_slot::WeakSlot};

pub struct ExperienceOrbEntity {
    entity: Entity,
    amount: u32,
    health: AtomicI32,
    orb_age: AtomicU32,
    following_player: WeakSlot<Player>,
    /// World `block_change_gen` when this orb settled into a verified resting state,
    /// or `u64::MAX` when active/unverified.
    resting_block_gen: AtomicU64,
}

impl ExperienceOrbEntity {
    const AIR_DRAG: f32 = 0.98;
    const DEFAULT_HEALTH: i32 = 5;

    pub fn new(entity: Entity, amount: u32) -> Self {
        entity.yaw.store(rand::random::<f32>() * 360.0);
        Self {
            entity,
            amount,
            health: AtomicI32::new(Self::DEFAULT_HEALTH),
            orb_age: AtomicU32::new(0),
            following_player: WeakSlot::new(),
            resting_block_gen: AtomicU64::new(u64::MAX),
        }
    }

    pub fn spawn(world: &Arc<World>, position: Vector3<f64>, amount: u32) {
        Self::spawn_with_direction(world, position, Vector3::new(0.0, 0.0, 0.0), amount);
    }

    fn new_with_direction(
        world: &Arc<World>,
        position: Vector3<f64>,
        direction: Vector3<f64>,
        amount: u32,
    ) -> Self {
        let entity = Entity::new(world.clone(), position, &EntityType::EXPERIENCE_ORB);
        let orb = Self::new(entity, amount);
        let mut velocity = Vector3::new(
            (rand::random::<f64>() * 0.2 - 0.1) * 2.0,
            rand::random::<f64>() * 0.2 * 2.0,
            (rand::random::<f64>() * 0.2 - 0.1) * 2.0,
        );
        if direction.length_squared() > 0.0 && direction.dot(&velocity) < 0.0 {
            velocity = velocity.multiply(-1.0, -1.0, -1.0);
        }
        let size = orb.entity.bounding_box.load().get_average_side_length();
        let offset = direction.normalize() * (size * 0.5);
        orb.entity.set_pos(position.add(&offset));
        orb.entity.set_velocity(velocity);
        if !world.is_space_empty(orb.entity.bounding_box.load()) {
            orb.unstuck_if_possible(size);
        }
        orb
    }

    fn unstuck_if_possible(&self, max_distance: f64) {
        let bounding_box = self.entity.bounding_box.load();
        let size = bounding_box.max - bounding_box.min;
        let center = (bounding_box.min + bounding_box.max) * 0.5;
        let half_distance = Vector3::new(max_distance, max_distance, max_distance) * 0.5;
        let allowed_centers = BoundingBox {
            min: center - half_distance,
            max: center + half_distance,
        };
        let world = self.entity.world.load();
        let (mut collisions, _) =
            world.get_block_collisions(allowed_centers.expand(size.x, size.y, size.z), self);
        {
            let border = world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let half = border.new_diameter * 0.5;
            let epsilon = f64::from(1.0e-5f32);
            collisions.retain(|shape| {
                shape.min.x >= border.center_x - half
                    && shape.max.x - epsilon < border.center_x + half
                    && shape.min.z >= border.center_z - half
                    && shape.max.z - epsilon < border.center_z + half
            });
        };
        let expanded_collisions = collisions
            .into_iter()
            .map(|shape| shape.expand(size.x * 0.5, size.y * 0.5, size.z * 0.5));
        if let Some(position) = closest_free_center(allowed_centers, center, expanded_collisions) {
            self.entity
                .set_pos(position.add_raw(0.0, -size.y * 0.5, 0.0));
        }
    }

    pub fn spawn_with_direction(
        world: &Arc<World>,
        position: Vector3<f64>,
        direction: Vector3<f64>,
        amount: u32,
    ) {
        let mut amount = amount;
        while amount > 0 {
            let i = Self::round_to_orb_size(amount);
            amount -= i;
            let orb = Arc::new(Self::new_with_direction(world, position, direction, i));
            world.spawn_entity(orb);
        }
    }

    /// Vanilla `ExperienceOrb.followNearbyPlayer`
    /// accelerate towards a player within 8 blocks.
    fn follow_nearby_player(&self) {
        let entity = &self.entity;
        let pos = entity.pos.load();
        let current = self.following_player.get();
        let had_target = current.is_some();
        let target_player = match current {
            Some(player)
                if !player.get_entity().is_removed()
                    && !player.is_spectator()
                    && player.get_entity().pos.load().squared_distance_to_vec(&pos) <= 64.0 =>
            {
                Some(player)
            }
            _ => {
                let nearest = entity.world.load().get_nearest_player(pos, 8.0, |player| {
                    !player.is_spectator() && !player.living_entity.is_dead_or_dying()
                });
                nearest.map_or_else(
                    || {
                        if had_target {
                            self.following_player.clear();
                        }
                        None
                    },
                    |player| {
                        self.following_player.set(&player);
                        Some(player)
                    },
                )
            }
        };
        let Some(player) = target_player else {
            return;
        };

        let target = player.get_entity();
        let target_pos = target
            .pos
            .load()
            .add_raw(0.0, target.get_eye_height() / 2.0, 0.0);
        let delta = target_pos.sub(&pos);
        let power = 1.0 - delta.length() / 8.0;
        entity
            .velocity
            .store(entity.velocity.load() + delta.normalize() * (power * power * 0.1));
        entity.velocity_dirty.store(true, Ordering::SeqCst);
    }

    #[inline]
    fn can_rest(&self, world: &World) -> bool {
        let entity = &self.entity;
        let pos = entity.pos.load();
        entity.on_ground.load(Ordering::Relaxed)
            && !entity.no_physics.load(Ordering::Relaxed)
            && !entity.first_tick.load(Ordering::Relaxed)
            && entity.velocity.load() == Vector3::default()
            && pos == entity.last_pos.load()
            && entity.yaw.load().to_bits() == entity.last_yaw.load().to_bits()
            && !entity.touching_water.load(Ordering::Relaxed)
            && !entity.touching_lava.load(Ordering::Relaxed)
            && !entity.is_in_powder_snow.load(Ordering::Relaxed)
            && !entity.was_in_powder_snow.load(Ordering::Relaxed)
            && entity.fire_ticks.load(Ordering::Relaxed) <= 0
            && !entity.has_visual_fire.load(Ordering::Relaxed)
            && (entity.flags.load(Ordering::Relaxed) & 1) == 0
            && !entity.has_portal_manager.load(Ordering::Relaxed)
            && entity.portal_cooldown.load(Ordering::Relaxed) == 0
            && entity.riding_cooldown.load(Ordering::Relaxed) == 0
            && !entity.has_vehicle_flag.load(Ordering::Relaxed)
            && !entity.has_passengers_flag.load(Ordering::Relaxed)
            && entity.movement_multiplier.load() == Vector3::default()
            && pos.y >= f64::from(world.get_bottom_y()) - 64.0
            && world.collidable_entity_count.load(Ordering::Relaxed) == 0
            && !entity.removed.load(Ordering::Relaxed)
    }

    #[inline]
    fn is_resting(&self, world: &World) -> bool {
        self.resting_block_gen.load(Ordering::Relaxed)
            == world.block_change_gen.load(Ordering::Relaxed)
            && self.can_rest(world)
    }

    const fn round_to_orb_size(value: u32) -> u32 {
        if value >= 2477 {
            2477
        } else if value >= 1237 {
            1237
        } else if value >= 617 {
            617
        } else if value >= 307 {
            307
        } else if value >= 149 {
            149
        } else if value >= 73 {
            73
        } else if value >= 37 {
            37
        } else if value >= 17 {
            17
        } else if value >= 7 {
            7
        } else if value >= 3 {
            3
        } else {
            1
        }
    }
}

fn closest_free_center(
    allowed_centers: BoundingBox,
    center: Vector3<f64>,
    collisions: impl Iterator<Item = BoundingBox>,
) -> Option<Vector3<f64>> {
    // Subtract expanded collision boxes, matching vanilla's ONLY_FIRST shape operation.
    let mut free_boxes = vec![allowed_centers];
    for collision in collisions {
        let mut remaining = Vec::new();
        for mut free in free_boxes {
            if !free.intersects(&collision) {
                remaining.push(free);
                continue;
            }
            for axis in [Axis::X, Axis::Y, Axis::Z] {
                if free.min.get_axis(axis) < collision.min.get_axis(axis) {
                    let mut piece = free;
                    piece.max.set_axis(axis, collision.min.get_axis(axis));
                    remaining.push(piece);
                    free.min.set_axis(axis, collision.min.get_axis(axis));
                }
                if free.max.get_axis(axis) > collision.max.get_axis(axis) {
                    let mut piece = free;
                    piece.min.set_axis(axis, collision.max.get_axis(axis));
                    remaining.push(piece);
                    free.max.set_axis(axis, collision.max.get_axis(axis));
                }
            }
        }
        free_boxes = remaining;
    }
    free_boxes
        .into_iter()
        .map(|free| {
            Vector3::new(
                center.x.clamp(free.min.x, free.max.x),
                center.y.clamp(free.min.y, free.max.y),
                center.z.clamp(free.min.z, free.max.z),
            )
        })
        .min_by(|a, b| {
            a.squared_distance_to_vec(&center)
                .total_cmp(&b.squared_distance_to_vec(&center))
        })
}

impl EntityBase for ExperienceOrbEntity {
    /// Vanilla `ExperienceOrb.doWaterSplashEffect` does nothing.
    fn do_water_splash_effect(&self, _caller: &dyn EntityBase) {}

    fn audited_reach(&self) -> Option<AuditedReach> {
        let entity = &self.entity;
        let world = entity.world.load();
        if self.is_resting(&world) && !world.has_nearby_alive_player(entity.pos.load(), 8.5) {
            return Some(AuditedReach {
                bounding_box: entity.bounding_box.load(),
                motion: (0.0, 0.0),
                entities: -1.0,
                players: 0.0,
                block_reads: 1.0,
                route: None,
                changes_blocks: false,
                pushable: false,
                full_column_block_reads: false,
                global: false,
                links: entity_islands::links_of_simple(self),
            });
        }
        let fluid_push = super::max_fluid_push_speed(world.dimension.fast_lava);
        let velocity = entity.velocity.load();
        let entities = if world.collidable_entity_count.load(Ordering::Relaxed) > 0 {
            0.0
        } else {
            -1.0
        };
        let mut reach = AuditedReach {
            bounding_box: entity.bounding_box.load(),
            motion: (
                velocity.x.hypot(velocity.z) + fluid_push,
                velocity.y.abs() + self.get_gravity() + SURFACE_UPWARD_ACCELERATION + fluid_push,
            ),
            entities,
            players: 0.0,
            block_reads: 2.0,
            route: None,
            changes_blocks: false,
            pushable: false,
            full_column_block_reads: false,
            global: false,
            links: entity_islands::links_of_simple(self),
        };
        reach.scan_contact_blocks(&world);
        Some(reach)
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_short("Health", self.health.load(Ordering::Relaxed) as i16);
    }

    fn teleport(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: Arc<World>,
    ) {
        self.resting_block_gen.store(u64::MAX, Ordering::Relaxed);
        self.entity.teleport(position, yaw, pitch, &world);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.resting_block_gen.store(u64::MAX, Ordering::Relaxed);
        self.health.store(
            nbt.get_short("Health")
                .map_or(Self::DEFAULT_HEALTH, i32::from),
            Ordering::Relaxed,
        );
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = &self.entity;
        let world = entity.world.load();
        let block_gen = world.block_change_gen.load(Ordering::Relaxed);
        let mut followed = false;
        if self.resting_block_gen.load(Ordering::Relaxed) == block_gen && self.can_rest(&world) {
            self.follow_nearby_player();
            followed = true;
            if entity.velocity.load() == Vector3::default() {
                let age = self.orb_age.fetch_add(1, Ordering::Relaxed);
                if age >= 6000 {
                    entity.remove();
                }
                return;
            }
        }
        if self.resting_block_gen.load(Ordering::Relaxed) != u64::MAX {
            self.resting_block_gen.store(u64::MAX, Ordering::Relaxed);
        }

        entity.tick(caller, server);
        let bounding_box = entity.bounding_box.load();

        let original_velo = entity.velocity.load();

        let mut velo = original_velo;

        let no_physics = !world.is_space_empty(bounding_box.expand(-1.0e-7, -1.0e-7, -1.0e-7));
        self.entity.no_physics.store(no_physics, Ordering::Relaxed);
        // TODO: isSubmergedIn
        if !no_physics {
            velo.y -= self.get_gravity();
        }

        entity.velocity.store(velo);
        if !followed {
            self.follow_nearby_player();
        }
        let velo = entity.velocity.load();

        entity.move_entity(caller, velo);

        entity.tick_block_collisions(caller);

        let on_ground = entity.on_ground.load(Ordering::Relaxed);
        let mut friction = Self::AIR_DRAG;
        if on_ground {
            let pos = entity.get_pos_with_y_offset(f64::from(0.999_999f32)).0;
            let block = world.get_block(&pos);
            friction *= block.slipperiness;
        }
        let mut velocity = entity.velocity.load() * f64::from(friction);
        if on_ground && velo.y < -self.get_gravity() {
            velocity.y = -velo.y * 0.4;
        }
        if on_ground && velocity.y.abs() <= 0.0 && velocity.horizontal_length_squared() < 1.0e-12 {
            velocity.x = 0.0;
            velocity.z = 0.0;
        }
        entity.velocity.store(velocity);

        let age = self.orb_age.fetch_add(1, Ordering::Relaxed);
        if age >= 6000 {
            entity.remove();
        } else if world.block_change_gen.load(Ordering::Relaxed) == block_gen
            && self.can_rest(&world)
            && world.is_box_pure_air(entity.bounding_box.load().expand(-1.0e-7, -1.0e-7, -1.0e-7))
        {
            self.resting_block_gen.store(block_gen, Ordering::Relaxed);
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn receives_player_touch(&self) -> bool {
        true
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }

        let event_world = self.entity.world.load_full();
        let mut event = crate::plugin::api::events::entity::entity_damage::EntityDamageEvent::new(
            event_world.clone(),
            self.entity.entity_id,
            damage_type,
            amount,
        );
        if let Some(server) = event_world.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            return false;
        }
        if !event.damage.is_finite() || event.damage <= 0.0 {
            return false;
        }

        self.entity.velocity_dirty.store(true, Ordering::Relaxed);
        let mut health = self.health.load(Ordering::Relaxed);
        loop {
            let remaining = (health as f32 - event.damage) as i32;
            match self.health.compare_exchange_weak(
                health,
                remaining,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    if remaining <= 0 {
                        self.entity.remove();
                    }
                    return true;
                }
                Err(current) => health = current,
            }
        }
    }

    fn on_player_collision(&self, player: &Arc<Player>) {
        let can_pickup = if let Ok(mut delay) = player.experience_pick_up_delay.try_lock()
            && *delay == 0
        {
            *delay = 2;
            true
        } else {
            false
        };
        if can_pickup {
            player.living_entity.pickup(&self.entity, 1);
            self.entity.remove();
            let amount = i32::try_from(self.amount).unwrap_or(i32::MAX);
            let remaining = player.apply_mending_from_xp(amount);
            if remaining > 0 {
                player.add_experience_points(remaining);
            }
        }
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }
    fn get_gravity(&self) -> f64 {
        0.03
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstuck_selects_nearest_free_center_and_leaves_enclosed_orbs_in_place() {
        let allowed = BoundingBox {
            min: Vector3::new(0.0, 0.0, 0.0),
            max: Vector3::new(1.0, 1.0, 1.0),
        };
        let center = Vector3::new(0.5, 0.5, 0.5);
        let wall = BoundingBox {
            min: Vector3::new(-1.0, -1.0, -1.0),
            max: Vector3::new(0.75, 2.0, 2.0),
        };
        let floor = BoundingBox {
            min: Vector3::new(-1.0, -1.0, -1.0),
            max: Vector3::new(2.0, 0.625, 2.0),
        };
        assert_eq!(
            closest_free_center(allowed, center, [wall, floor].into_iter()),
            Some(Vector3::new(0.75, 0.625, 0.5))
        );
        assert_eq!(
            closest_free_center(allowed, center, [allowed].into_iter()),
            None
        );
    }
}
