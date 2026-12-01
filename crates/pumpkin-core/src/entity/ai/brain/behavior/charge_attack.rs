use std::sync::Arc;

use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::sound::Sound;
use pumpkin_util::math::vector3::Vector3;

use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, MemoryStatus, types};
use super::Behavior;
use crate::enchantment::EnchantmentHelper;
use crate::entity::EntityBase;
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::combat::cause_extra_knockback;
use crate::entity::mob::Mob;
use crate::world::World;

const ENTRY_CONDITIONS: [(MemoryModuleId, MemoryStatus); 2] = [
    (types::CHARGE_COOLDOWN_TICKS.id(), MemoryStatus::ValueAbsent),
    (types::ATTACK_TARGET.id(), MemoryStatus::ValuePresent),
];

/// Charges straight at `ATTACK_TARGET` at fixed velocity until impact, timeout, or loss of sight.
pub struct ChargeAttack {
    time_between_attacks: i32,
    charge_targeting: TargetPredicate,
    speed: f32,
    knockback_force: f32,
    max_charge_distance: f64,
    max_target_detection_distance: f64,
    charge_sound: Sound,
    charge_velocity_vector: Vector3<f64>,
    start_position: Vector3<f64>,
}

impl ChargeAttack {
    #[must_use]
    pub const fn new(
        time_between_attacks: i32,
        charge_targeting: TargetPredicate,
        speed: f32,
        knockback_force: f32,
        max_charge_distance: f64,
        max_target_detection_distance: f64,
        charge_sound: Sound,
    ) -> Self {
        Self {
            time_between_attacks,
            charge_targeting,
            speed,
            knockback_force,
            max_charge_distance,
            max_target_detection_distance,
            charge_sound,
            charge_velocity_vector: Vector3::new(0.0, 0.0, 0.0),
            start_position: Vector3::new(0.0, 0.0, 0.0),
        }
    }

    fn deal_damage_and_knockback(
        world: &Arc<World>,
        mob: &dyn Mob,
        target: &dyn EntityBase,
        speed: f32,
        knockback_force: f32,
    ) {
        let victim = target.get_entity();
        if victim.is_removed() || !Arc::ptr_eq(&victim.world.load(), world) {
            return;
        }
        let living = &mob.get_mob_entity().living_entity;
        let attack_damage = living.get_attribute_value(&Attributes::ATTACK_DAMAGE) as f32;

        if target.damage_with_context(
            target,
            attack_damage,
            DamageType::MOB_ATTACK,
            None,
            Some(mob),
            Some(mob),
        ) {
            EnchantmentHelper::on_post_attack(
                mob,
                target,
                &living.held_item(mob),
                DamageType::MOB_ATTACK,
            );
        }

        let attacker = mob.get_entity();
        if attacker.is_removed()
            || victim.is_removed()
            || !Arc::ptr_eq(&attacker.world.load(), world)
            || !Arc::ptr_eq(&victim.world.load(), world)
        {
            return;
        }

        let speed_level = living
            .get_effect(&StatusEffect::SPEED)
            .map_or(0, |effect| i32::from(effect.amplifier) + 1);
        let slowness_level = living
            .get_effect(&StatusEffect::SLOWNESS)
            .map_or(0, |effect| i32::from(effect.amplifier) + 1);
        let effect_bonus = 0.25 * (speed_level - slowness_level) as f32;
        let move_speed = living.get_attribute_value(&Attributes::MOVEMENT_SPEED) as f32;
        let factor = (speed * move_speed).clamp(0.2, 2.0) + effect_bonus;

        cause_extra_knockback(
            attacker,
            target,
            f64::from(factor * knockback_force),
            attack_damage,
        );
    }
}

impl Behavior for ChargeAttack {
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        &ENTRY_CONDITIONS
    }

    fn check_extra_start_conditions(&mut self, tick: &mut BrainTick<'_>) -> bool {
        tick.state.has_memory_value(types::ATTACK_TARGET.id())
    }

    fn can_still_use(&mut self, tick: &mut BrainTick<'_>) -> bool {
        let Some(target) = tick.state.get(types::ATTACK_TARGET) else {
            return false;
        };
        if tick.mob.is_tamed() {
            return false;
        }
        let pos = tick.mob.get_entity().pos.load();
        if (pos - self.start_position).length_squared()
            >= self.max_charge_distance * self.max_charge_distance
        {
            return false;
        }
        let target_pos = target.get_entity().pos.load();
        if (target_pos - pos).length_squared()
            >= self.max_target_detection_distance * self.max_target_detection_distance
        {
            return false;
        }
        if !tick.mob.has_line_of_sight(target.get_entity()) {
            return false;
        }
        !tick
            .state
            .has_memory_value(types::CHARGE_COOLDOWN_TICKS.id())
    }

    fn start(&mut self, tick: &mut BrainTick<'_>) {
        let pos = tick.mob.get_entity().pos.load();
        self.start_position = pos;
        let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() else {
            return;
        };
        let direction = (target.get_entity().pos.load() - pos).normalize();
        self.charge_velocity_vector = direction * f64::from(self.speed);
        if self.can_still_use(tick) {
            let sound = self.charge_sound;
            tick.defer(move |mob| {
                mob.play_entity_sound(sound, 1.0, 1.0);
            });
        }
    }

    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() else {
            return;
        };
        tick.mob
            .get_mob_entity()
            .look_at_entity(target.as_ref(), 360.0, 360.0);
        tick.mob
            .get_entity()
            .set_velocity(self.charge_velocity_vector);

        let aabb = tick.mob.get_entity().bounding_box.load();
        let hit = tick
            .world
            .get_entities_at_box(&aabb)
            .into_iter()
            .chain(
                tick.world
                    .get_players_at_box(&aabb)
                    .into_iter()
                    .map(|player| player as Arc<dyn EntityBase>),
            )
            .find(|candidate| {
                candidate.get_living_entity().is_some()
                    && self
                        .charge_targeting
                        .test(tick.world, Some(tick.mob), candidate.as_ref())
            });

        if let Some(hit) = hit {
            if tick
                .mob
                .get_entity()
                .has_passenger(hit.get_entity().entity_id)
            {
                return;
            }
            let world = tick.world.clone();
            let speed = self.speed;
            let knockback_force = self.knockback_force;
            let cooldown = self.time_between_attacks;
            tick.defer_with_update(
                move |mob| {
                    Self::deal_damage_and_knockback(
                        &world,
                        mob,
                        hit.as_ref(),
                        speed,
                        knockback_force,
                    );
                },
                move |tick, ()| {
                    tick.state.set(types::CHARGE_COOLDOWN_TICKS, cooldown);
                    tick.state.erase(types::ATTACK_TARGET.id());
                },
            );
        }
    }

    fn stop(&mut self, tick: &mut BrainTick<'_>, _timed_out: bool) {
        tick.state
            .set(types::CHARGE_COOLDOWN_TICKS, self.time_between_attacks);
        tick.state.erase(types::ATTACK_TARGET.id());
    }

    fn debug_name(&self) -> &'static str {
        "ChargeAttack"
    }
}
