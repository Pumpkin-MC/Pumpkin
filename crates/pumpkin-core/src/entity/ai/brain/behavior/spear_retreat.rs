use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, MemoryStatus, types, value::SpearStatus};
use super::spear_approach::{able_to_attack, is_using_item, mount_charge_speed_modifier, move_to};
use super::{Behavior, Timed, utils};
use crate::entity::ai::util::land_random_pos;

pub const MIN_COOLDOWN_DISTANCE: i32 = 9;
pub const MAX_COOLDOWN_DISTANCE: i32 = 11;
pub const MAX_FLEEING_TIME: i32 = 100;

const ENTRY_CONDITIONS: [(MemoryModuleId, MemoryStatus); 1] =
    [(types::SPEAR_STATUS.id(), MemoryStatus::ValuePresent)];

pub struct SpearRetreat {
    speed_modifier_when_repositioning: f64,
}

impl SpearRetreat {
    #[must_use]
    pub fn behavior(speed_modifier_when_repositioning: f64) -> Timed<Self> {
        Timed::new(Self {
            speed_modifier_when_repositioning,
        })
    }
}

impl Behavior for SpearRetreat {
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        &ENTRY_CONDITIONS
    }

    fn min_duration(&self) -> i32 {
        MAX_FLEEING_TIME
    }

    fn max_duration(&self) -> i32 {
        MAX_FLEEING_TIME
    }

    fn check_extra_start_conditions(&mut self, tick: &mut BrainTick<'_>) -> bool {
        if !able_to_attack(tick) || is_using_item(tick.mob) {
            return false;
        }
        if tick
            .state
            .get(types::SPEAR_STATUS)
            .copied()
            .unwrap_or(SpearStatus::Approach)
            != SpearStatus::Retreat
        {
            return false;
        }
        let Some(target) = tick.state.get(types::ATTACK_TARGET) else {
            return false;
        };
        let target_pos = target.get_entity().pos.load();
        let distance = tick
            .mob
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target_pos)
            .sqrt();
        let mount_distance = if tick.mob.get_entity().has_vehicle() {
            2.0
        } else {
            0.0
        };
        let Some(away_pos) = land_random_pos::get_pos_away_between_with_brain(
            tick.mob,
            (f64::from(MIN_COOLDOWN_DISTANCE) + mount_distance - distance).max(0.0),
            (f64::from(MAX_COOLDOWN_DISTANCE) + mount_distance - distance).max(1.0),
            7,
            target_pos,
            Some(&*tick.state),
        ) else {
            return false;
        };
        tick.state.set(types::SPEAR_FLEEING_POSITION, away_pos);
        true
    }

    fn start(&mut self, tick: &mut BrainTick<'_>) {
        tick.mob.get_mob_entity().set_attacking(true);
        tick.state.set(types::SPEAR_FLEEING_TIME, 0);
        if let Some(&flee_pos) = tick.state.get(types::SPEAR_FLEEING_POSITION) {
            let speed_modifier = mount_charge_speed_modifier(tick.mob);
            move_to(
                tick.mob,
                flee_pos,
                speed_modifier * self.speed_modifier_when_repositioning,
            );
        }
    }

    fn can_still_use(&mut self, tick: &mut BrainTick<'_>) -> bool {
        // Matches vanilla SpearRetreat.canStillUse verbatim.
        tick.state
            .get(types::SPEAR_FLEEING_TIME)
            .copied()
            .unwrap_or(MAX_FLEEING_TIME)
            < MAX_FLEEING_TIME
            && tick
                .state
                .has_memory_value(types::SPEAR_FLEEING_POSITION.id())
            && !tick.mob.is_navigator_idle()
            && able_to_attack(tick)
    }

    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() else {
            return;
        };
        let speed_modifier = mount_charge_speed_modifier(tick.mob);
        utils::look_at_entity(tick.state, target);
        let fleeing_time = tick
            .state
            .get(types::SPEAR_FLEEING_TIME)
            .copied()
            .unwrap_or(0)
            + 1;
        tick.state.set(types::SPEAR_FLEEING_TIME, fleeing_time);
        if let Some(&flee_pos) = tick.state.get(types::SPEAR_FLEEING_POSITION) {
            move_to(
                tick.mob,
                flee_pos,
                speed_modifier * self.speed_modifier_when_repositioning,
            );
        }
    }

    fn stop(&mut self, tick: &mut BrainTick<'_>, _timed_out: bool) {
        let mob_entity = tick.mob.get_mob_entity();
        mob_entity.steered().navigator().stop();
        mob_entity.set_attacking(false);
        tick.defer(|mob| {
            mob.get_mob_entity().living_entity.clear_active_hand();
        });
        tick.state.erase(types::SPEAR_FLEEING_TIME.id());
        tick.state.erase(types::SPEAR_FLEEING_POSITION.id());
        tick.state.erase(types::SPEAR_STATUS.id());
    }

    fn debug_name(&self) -> &'static str {
        "SpearRetreat"
    }
}
