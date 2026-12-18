use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::control::ghast_move_control::GhastMoveControl;
use crate::entity::ai::goal::random_float_around::RandomFloatAroundGoal;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::custom_sound::CustomSound;
use crate::entity::projectile::fireball::FireballEntity;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{Controls, Goal},
    mob::{Mob, MobEntity},
};

const GHAST_HUNTS: &[Hunt] = &[Hunt::new(1, TargetMatch::Type(&EntityType::PLAYER), true)
    .matching(hunting::within_four_blocks_height)];

/// Ghasts only face and shoot targets within 64 blocks.
const MAX_TARGET_DISTANCE_SQUARED: f64 = 4096.0;
const FIREBALL_SPAWN_DISTANCE: f64 = 4.0;

pub struct GhastEntity {
    pub mob_entity: MobEntity,
    pub is_charging: AtomicBool,
    pub explosion_power: AtomicI32,
}

impl GhastEntity {
    pub const DEFAULT_EXPLOSION_POWER: i32 = 1;

    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let ghast = Self {
            mob_entity,
            is_charging: AtomicBool::new(false),
            explosion_power: AtomicI32::new(Self::DEFAULT_EXPLOSION_POWER),
        };

        let mob_arc = Arc::new(ghast);

        *mob_arc
            .mob_entity
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Box::new(GhastMoveControl::new(false, None));

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            // Priority 5: Random floating around
            goal_selector.add_goal(5, Box::new(RandomFloatAroundGoal::new()));

            // Priority 7: Face target / movement direction
            goal_selector.add_goal(7, Box::new(GhastLookGoal::new()));

            // Priority 7: Shoot large fireballs at target
            goal_selector.add_goal(
                7,
                Box::new(GhastShootFireballGoal::new(Arc::downgrade(&mob_arc))),
            );

            let target_selector = &mob_arc.mob_entity.target_selector;

            // Priority 1: Target nearest player within vertical proximity
            hunting::apply(target_selector, &mob_arc.mob_entity, GHAST_HUNTS);
        };

        mob_arc
    }

    pub fn set_charging(&self, charging: bool) {
        self.is_charging.store(charging, Ordering::Relaxed);
        let entity = &self.mob_entity.living_entity.entity;
        entity.set_synced_data(tracked_data::ghast::DATA_IS_CHARGING, charging);
    }

    #[must_use]
    pub fn is_charging(&self) -> bool {
        self.is_charging.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn get_explosion_power(&self) -> i32 {
        self.explosion_power.load(Ordering::Relaxed)
    }

    pub fn set_explosion_power(&self, power: i32) {
        self.explosion_power.store(power, Ordering::Relaxed);
    }

    fn shoot_fireball(&self, target: &Entity) {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let pos = entity.pos.load();
        let view = Vector3::rotation_vector(
            f64::from(entity.pitch.load()),
            f64::from(entity.head_yaw.load()),
        );
        let spawn_pos = Vector3::new(
            pos.x + view.x * FIREBALL_SPAWN_DISTANCE,
            entity.get_y(0.5) + 0.5,
            pos.z + view.z * FIREBALL_SPAWN_DISTANCE,
        );
        let target_pos = target.pos.load();
        let target_center = Vector3::new(target_pos.x, target.get_y(0.5), target_pos.z);

        if !entity.is_silent() {
            world.sync_world_event(WorldEvent::SoundGhastFireball, entity.block_pos.load(), 0);
        }

        let base = Entity::new(world.clone(), spawn_pos, &EntityType::FIREBALL);
        let fireball = FireballEntity::new_shot(base, entity, target_center - spawn_pos);
        fireball.set_explosion_power(self.get_explosion_power() as f32);
        world.spawn_entity(Arc::new(fireball));
    }
}

fn is_reflected_fireball(source: Option<&dyn EntityBase>, cause: Option<&dyn EntityBase>) -> bool {
    source.is_some_and(|source| source.get_entity().entity_type == &EntityType::FIREBALL)
        && cause.is_some_and(|cause| cause.get_player().is_some())
}

impl Mob for GhastEntity {
    fn is_monster_class(&self) -> bool {
        false
    }

    fn mob_support_quad_leash_as_holder(&self) -> bool {
        true
    }

    fn mob_leash_elastic_distance(&self) -> f64 {
        10.0
    }

    fn mob_leash_snap_distance(&self) -> f64 {
        16.0
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.ambient_sound
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn on_climbable(&self) -> bool {
        false
    }

    fn should_check_fall_damage(&self) -> bool {
        false
    }

    fn travel(&self, caller: &dyn EntityBase) -> bool {
        self.mob_entity
            .living_entity
            .travel_flying_with_speed(caller, 0.02);
        true
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        if self.is_charging() {
            entity.set_synced_data(tracked_data::ghast::DATA_IS_CHARGING, true);
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_byte("ExplosionPower", self.get_explosion_power() as i8);
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_explosion_power(
            nbt.get_numeric_int("ExplosionPower")
                .map_or(Self::DEFAULT_EXPLOSION_POWER, |power| {
                    i32::from(power as i8)
                }),
        );
    }

    fn mob_is_invulnerable_to(
        &self,
        damage_type: &DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let entity = self.get_entity();
        (entity.invulnerable.load(Ordering::Relaxed)
            && !damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY))
            || (!is_reflected_fireball(source, cause)
                && entity.is_invulnerable_to(damage_type, cause))
    }

    fn mob_hurt_server(
        &self,
        _amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> Option<bool> {
        if !is_reflected_fireball(source, cause) {
            return None;
        }
        self.mob_entity.living_entity.damage_with_context(
            self,
            1000.0,
            damage_type,
            position,
            source,
            cause,
        );
        Some(true)
    }
}

impl CustomSound for GhastEntity {
    fn death_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.death_sound
    }

    fn hurt_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.hurt_sound
    }

    fn sound_volume(&self) -> f32 {
        5.0
    }
}

pub struct GhastLookGoal {
    goal_control: Controls,
}

impl Default for GhastLookGoal {
    fn default() -> Self {
        Self {
            goal_control: Controls::LOOK,
        }
    }
}

impl GhastLookGoal {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Goal for GhastLookGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        true
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let entity = mob.get_entity();
        let direction = if let Some(target) = mob.get_mob_entity().get_target() {
            let delta = target.get_entity().pos.load() - entity.pos.load();
            if delta.length_squared() >= MAX_TARGET_DISTANCE_SQUARED {
                return;
            }
            delta
        } else {
            entity.velocity.load()
        };
        let yaw = -(direction.x.atan2(direction.z) as f32).to_degrees();
        entity.yaw.store(yaw);
        entity.body_yaw.store(yaw);
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}

pub struct GhastShootFireballGoal {
    ghast: Weak<GhastEntity>,
    charge_time: i32,
}

impl GhastShootFireballGoal {
    #[must_use]
    pub const fn new(ghast: Weak<GhastEntity>) -> Self {
        Self {
            ghast,
            charge_time: 0,
        }
    }
}

impl Goal for GhastShootFireballGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.get_mob_entity().get_target().is_some()
    }

    fn start(&mut self, _mob: &dyn Mob) {
        self.charge_time = 0;
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        if let Some(ghast) = self.ghast.upgrade() {
            ghast.set_charging(false);
        }
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(ghast) = self.ghast.upgrade() else {
            return;
        };
        let Some(target) = ghast.mob_entity.get_target() else {
            return;
        };

        let entity = ghast.get_entity();
        let target = target.get_entity();
        let distance_sq = entity
            .pos
            .load()
            .squared_distance_to_vec(&target.pos.load());

        if distance_sq < MAX_TARGET_DISTANCE_SQUARED && mob.has_line_of_sight(target) {
            self.charge_time += 1;

            if self.charge_time == 10 && !entity.is_silent() {
                entity.world.load().sync_world_event(
                    WorldEvent::SoundGhastWarning,
                    entity.block_pos.load(),
                    0,
                );
            }

            if self.charge_time == 20 {
                ghast.shoot_fireball(target);
                self.charge_time = -40;
            }
        } else if self.charge_time > 0 {
            self.charge_time -= 1;
        }

        ghast.set_charging(self.charge_time > 10);
    }

    fn controls(&self) -> Controls {
        Controls::empty()
    }
}
