use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tracked_data;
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

    fn modify_incoming_damage(&self, amount: f32, damage_type: DamageType) -> f32 {
        if damage_type.id == DamageType::FIREBALL.id {
            1000.0
        } else {
            amount
        }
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
        let mob_entity = mob.get_mob_entity();
        let target_opt = mob_entity.get_target();

        if let Some(target) = target_opt {
            let mob_pos = mob_entity.living_entity.entity.pos.load();
            let target_pos = target.get_entity().pos.load();

            if mob_pos.squared_distance_to_vec(&target_pos) < 4096.0 {
                let dx = target_pos.x - mob_pos.x;
                let dz = target_pos.z - mob_pos.z;
                let yaw = (-f64::atan2(dx, dz).to_degrees()) as f32;
                mob_entity.living_entity.entity.yaw.store(yaw);
                mob_entity.living_entity.entity.head_yaw.store(yaw);
            }
        } else {
            let velocity = mob_entity.living_entity.entity.velocity.load();
            if velocity.x != 0.0 || velocity.z != 0.0 {
                let yaw = (-f64::atan2(velocity.x, velocity.z).to_degrees()) as f32;
                mob_entity.living_entity.entity.yaw.store(yaw);
                mob_entity.living_entity.entity.head_yaw.store(yaw);
            }
        }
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
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        let Some(ghast) = self.ghast.upgrade() else {
            return false;
        };
        let target = ghast.mob_entity.get_target();
        target.is_some_and(|t| t.get_entity().is_alive())
    }

    fn should_continue(&mut self, _mob: &dyn Mob) -> bool {
        let Some(ghast) = self.ghast.upgrade() else {
            return false;
        };
        let target = ghast.mob_entity.get_target();
        target.is_some_and(|t| t.get_entity().is_alive())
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

    fn tick(&mut self, _mob: &dyn Mob) {
        let Some(ghast) = self.ghast.upgrade() else {
            return;
        };

        let target_opt = ghast.mob_entity.get_target();
        let Some(target) = target_opt else {
            return;
        };

        let entity = &ghast.mob_entity.living_entity.entity;
        let ghast_pos = entity.pos.load();
        let target_pos = target.get_entity().pos.load();
        let dist_sq = ghast_pos.squared_distance_to_vec(&target_pos);

        if dist_sq < 4096.0 {
            let world = entity.world.load();
            self.charge_time += 1;

            if self.charge_time == 10 {
                world.play_sound_fine(
                    Sound::EntityGhastWarn,
                    SoundCategory::Hostile,
                    &ghast_pos,
                    5.0,
                    1.0,
                );
            }

            if self.charge_time == 20 {
                world.play_sound_fine(
                    Sound::EntityGhastShoot,
                    SoundCategory::Hostile,
                    &ghast_pos,
                    5.0,
                    1.0,
                );

                let yaw_rad = f64::from(entity.yaw.load()).to_radians();
                let pitch_rad = f64::from(entity.pitch.load()).to_radians();
                let view_x = -pitch_rad.cos() * yaw_rad.sin();
                let view_z = pitch_rad.cos() * yaw_rad.cos();

                let spawn_pos = Vector3::new(
                    ghast_pos.x + view_x * 4.0,
                    ghast_pos.y + 2.5,
                    ghast_pos.z + view_z * 4.0,
                );

                let target_y = target_pos.y + target.get_entity().get_eye_height() * 0.5;
                let dir_x = target_pos.x - spawn_pos.x;
                let dir_y = target_y - spawn_pos.y;
                let dir_z = target_pos.z - spawn_pos.z;
                let direction = Vector3::new(dir_x, dir_y, dir_z);

                let fireball_base = Entity::from_uuid(
                    uuid::Uuid::new_v4(),
                    world.clone(),
                    spawn_pos,
                    &EntityType::FIREBALL,
                );

                let fireball = FireballEntity::new_shot(fireball_base, entity, direction);
                fireball
                    .explosion_power
                    .store(ghast.get_explosion_power() as f32, Ordering::Relaxed);

                world.spawn_entity_non_save(Arc::new(fireball));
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
