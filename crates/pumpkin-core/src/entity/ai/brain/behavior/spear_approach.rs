use std::sync::atomic::Ordering;

use pumpkin_data::data_component_impl::{EquipmentSlot, KineticWeaponImpl};

use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, MemoryStatus, types, value::SpearStatus};
use super::{Behavior, Timed, utils};
use crate::entity::EntityBase;
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::mob::Mob;

pub(super) const SPEAR_USE_DURATION: i32 = 72_000;

const ENTRY_CONDITIONS: [(MemoryModuleId, MemoryStatus); 1] =
    [(types::SPEAR_STATUS.id(), MemoryStatus::ValueAbsent)];

pub(super) fn kinetic_weapon(mob: &dyn Mob) -> Option<KineticWeaponImpl> {
    mob.get_mob_entity()
        .living_entity
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&EquipmentSlot::MAIN_HAND)
        .get_data_component::<KineticWeaponImpl>()
        .cloned()
}

pub(super) fn is_using_item(mob: &dyn Mob) -> bool {
    mob.get_mob_entity()
        .living_entity
        .item_use_time
        .load(Ordering::Relaxed)
        > 0
}

pub(super) fn able_to_attack(tick: &BrainTick<'_>) -> bool {
    tick.state.has_memory_value(types::ATTACK_TARGET.id()) && kinetic_weapon(tick.mob).is_some()
}

pub(super) fn mount_charge_speed_modifier(mob: &dyn Mob) -> f64 {
    mob.get_entity()
        .get_root_vehicle()
        .as_deref()
        .and_then(EntityBase::get_mob)
        .map_or(1.0, |vehicle| f64::from(vehicle.charge_speed_modifier()))
}

pub(super) fn move_to(
    mob: &dyn Mob,
    destination: pumpkin_util::math::vector3::Vector3<f64>,
    speed: f64,
) {
    mob.get_mob_entity()
        .steered()
        .navigator()
        .set_progress(NavigatorGoal {
            current_progress: mob.get_entity().pos.load(),
            destination,
            speed,
        });
}

pub struct SpearApproach {
    speed_modifier_when_repositioning: f64,
    approach_distance_sq: f64,
}

impl SpearApproach {
    #[must_use]
    pub fn behavior(speed_modifier_when_repositioning: f64, approach_distance: f32) -> Timed<Self> {
        Timed::new(Self {
            speed_modifier_when_repositioning,
            approach_distance_sq: f64::from(approach_distance * approach_distance),
        })
    }

    fn far_enough(&self, tick: &BrainTick<'_>) -> bool {
        let Some(target) = tick.state.get(types::ATTACK_TARGET) else {
            return false;
        };
        tick.mob
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target.get_entity().pos.load())
            > self.approach_distance_sq
    }
}

const NO_TIMEOUT: i32 = i32::MAX / 2;

impl Behavior for SpearApproach {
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
        able_to_attack(tick) && !is_using_item(tick.mob)
    }

    fn start(&mut self, tick: &mut BrainTick<'_>) {
        tick.mob.get_mob_entity().set_attacking(true);
        tick.state.set(types::SPEAR_STATUS, SpearStatus::Approach);
    }

    fn can_still_use(&mut self, tick: &mut BrainTick<'_>) -> bool {
        able_to_attack(tick) && self.far_enough(tick)
    }

    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() else {
            return;
        };
        let speed_modifier = mount_charge_speed_modifier(tick.mob);
        let destination = target.get_entity().pos.load();
        utils::look_at_entity(tick.state, target);
        move_to(
            tick.mob,
            destination,
            speed_modifier * self.speed_modifier_when_repositioning,
        );
    }

    fn stop(&mut self, tick: &mut BrainTick<'_>, _timed_out: bool) {
        tick.mob.get_mob_entity().steered().navigator().stop();
        if able_to_attack(tick) {
            tick.state.set(types::SPEAR_STATUS, SpearStatus::Charging);
        } else {
            tick.state.erase(types::SPEAR_STATUS.id());
        }
    }

    fn debug_name(&self) -> &'static str {
        "SpearApproach"
    }
}
