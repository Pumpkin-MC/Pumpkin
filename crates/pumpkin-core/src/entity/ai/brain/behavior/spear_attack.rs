use pumpkin_util::Hand;

use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, MemoryStatus, types, value::SpearStatus};
use super::spear_approach::{
    SPEAR_USE_DURATION, able_to_attack, is_using_item, kinetic_weapon, mount_charge_speed_modifier,
    move_to,
};
use super::{Behavior, Timed, utils};
use crate::entity::ai::util::land_random_pos;
use crate::entity::mob::Mob;

pub const MIN_REPOSITION_DISTANCE: i32 = 6;
pub const MAX_REPOSITION_DISTANCE: i32 = 7;

const ENTRY_CONDITIONS: [(MemoryModuleId, MemoryStatus); 1] =
    [(types::SPEAR_STATUS.id(), MemoryStatus::ValuePresent)];

pub struct SpearAttack {
    speed_modifier_when_charging: f64,
    speed_modifier_when_repositioning: f64,
    target_in_range_radius_sq: f64,
}

impl SpearAttack {
    #[must_use]
    pub fn behavior(
        speed_modifier_when_charging: f64,
        speed_modifier_when_repositioning: f64,
        target_in_range_radius: f32,
    ) -> Timed<Self> {
        Timed::new(Self {
            speed_modifier_when_charging,
            speed_modifier_when_repositioning,
            target_in_range_radius_sq: f64::from(target_in_range_radius * target_in_range_radius),
        })
    }

    fn kinetic_weapon_use_duration(mob: &dyn Mob) -> i32 {
        kinetic_weapon(mob).map_or(0, |weapon| {
            weapon.delay_ticks
                + weapon
                    .damage_conditions
                    .as_ref()
                    .map_or(0, |condition| condition.max_duration_ticks)
        })
    }
}

const NO_TIMEOUT: i32 = i32::MAX / 2;

impl Behavior for SpearAttack {
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        &ENTRY_CONDITIONS
    }

    fn min_duration(&self) -> i32 {
        NO_TIMEOUT
    }

    fn max_duration(&self) -> i32 {
        NO_TIMEOUT
    }

    fn check_extra_start_conditions(&mut self, tick: &mut BrainTick<'_>) -> bool {
        tick.state
            .get(types::SPEAR_STATUS)
            .copied()
            .unwrap_or(SpearStatus::Approach)
            == SpearStatus::Charging
            && able_to_attack(tick)
            && !is_using_item(tick.mob)
    }

    fn start(&mut self, tick: &mut BrainTick<'_>) {
        let mob_entity = tick.mob.get_mob_entity();
        mob_entity.set_attacking(true);
        tick.state.set(
            types::SPEAR_ENGAGE_TIME,
            Self::kinetic_weapon_use_duration(tick.mob),
        );
        tick.state.erase(types::SPEAR_CHARGE_POSITION.id());
        let stack = mob_entity.living_entity.held_item(tick.mob);
        tick.defer(move |mob| {
            mob.get_mob_entity().living_entity.set_active_hand(
                Hand::Right,
                stack,
                SPEAR_USE_DURATION,
            );
        });
    }

    fn can_still_use(&mut self, tick: &mut BrainTick<'_>) -> bool {
        tick.state
            .get(types::SPEAR_ENGAGE_TIME)
            .copied()
            .unwrap_or(0)
            > 0
            && able_to_attack(tick)
    }

    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() else {
            return;
        };
        let mob_entity = tick.mob.get_mob_entity();
        let target_pos = target.get_entity().pos.load();
        let target_dist_sq = mob_entity
            .living_entity
            .entity
            .pos
            .load()
            .squared_distance_to_vec(&target_pos);
        let speed_modifier = mount_charge_speed_modifier(tick.mob);
        let mount_distance = if mob_entity.living_entity.entity.has_vehicle() {
            2.0
        } else {
            0.0
        };

        utils::look_at_entity(tick.state, target);
        let engage_time = tick
            .state
            .get(types::SPEAR_ENGAGE_TIME)
            .copied()
            .unwrap_or(0)
            - 1;
        tick.state.set(types::SPEAR_ENGAGE_TIME, engage_time);

        if let Some(&away_pos) = tick.state.get(types::SPEAR_CHARGE_POSITION) {
            move_to(
                tick.mob,
                away_pos,
                speed_modifier * self.speed_modifier_when_repositioning,
            );
            if tick.mob.is_navigator_idle() {
                tick.state.erase(types::SPEAR_CHARGE_POSITION.id());
            }
        } else {
            move_to(
                tick.mob,
                target_pos,
                speed_modifier * self.speed_modifier_when_charging,
            );
            if target_dist_sq < self.target_in_range_radius_sq || tick.mob.is_navigator_idle() {
                let distance = target_dist_sq.sqrt();
                let new_away_pos = land_random_pos::get_pos_away_between_with_brain(
                    tick.mob,
                    f64::from(MIN_REPOSITION_DISTANCE) + mount_distance - distance,
                    f64::from(MAX_REPOSITION_DISTANCE) + mount_distance - distance,
                    7,
                    target_pos,
                    Some(&*tick.state),
                );
                tick.state
                    .set_optional(types::SPEAR_CHARGE_POSITION, new_away_pos);
            }
        }
    }

    fn stop(&mut self, tick: &mut BrainTick<'_>, _timed_out: bool) {
        let mob_entity = tick.mob.get_mob_entity();
        mob_entity.steered().navigator().stop();
        tick.defer(|mob| {
            mob.get_mob_entity().living_entity.clear_active_hand();
        });
        tick.state.erase(types::SPEAR_CHARGE_POSITION.id());
        tick.state.erase(types::SPEAR_ENGAGE_TIME.id());
        if able_to_attack(tick) {
            tick.state.set(types::SPEAR_STATUS, SpearStatus::Retreat);
        } else {
            tick.state.erase(types::SPEAR_STATUS.id());
        }
    }

    fn debug_name(&self) -> &'static str {
        "SpearAttack"
    }
}
