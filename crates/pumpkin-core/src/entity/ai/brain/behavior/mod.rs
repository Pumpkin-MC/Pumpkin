use std::sync::Arc;

use super::BrainTick;
use super::memory::MemoryModuleId;
use super::memory::position_tracker::PositionTracker;

pub mod animal_make_love;
pub mod animal_panic;
pub mod baby_follow_adult;
pub mod back_up_if_too_close;
pub mod become_passive_if_memory_present;
pub mod charge_attack;
pub mod copy_memory_with_expiry;
pub mod count_down_cooldown_ticks;
pub mod crisis;
pub mod croak;
pub mod crossbow_attack;
pub mod dismount_or_skip_mounting;
pub mod do_nothing;
pub mod door;
pub mod erase_memory_if;
pub mod follow_temptation;
pub mod gate;
pub mod go_and_give_items_to_target;
pub mod go_to_target_location;
pub mod go_to_wanted_item;
pub mod interact;
pub mod job_site;
pub mod long_jump;
pub mod look_at_target_sink;
pub mod melee_attack;
pub mod mount;
pub mod move_to_target_sink;
pub mod one_shot;
pub mod poi_walk;
pub mod prepare_ram_nearest_target;
pub mod ram_target;
pub mod random_look_around;
pub mod random_stroll;
pub mod rest;
pub mod set_entity_look_target_sometimes;
pub mod set_walk_target_from_attack_target_if_target_out_of_reach;
pub mod set_walk_target_from_look_target;
pub mod shuffling_list;
pub mod spear_approach;
pub mod spear_attack;
pub mod spear_retreat;
pub mod start_attacking;
pub mod start_celebrating_if_target_dead;
pub mod stay_close_to_target;
pub mod stop_attacking_if_target_invalid;
pub mod stop_being_angry_if_target_dead;
pub mod swim;
pub mod timed;
pub mod transport_items_between_containers;
pub mod try_find_land;
pub mod try_find_liquid;
pub mod try_lay_spawn_on_fluid_near_land;
pub mod update_activity_from_schedule;
pub mod utils;
pub mod work;

pub use animal_make_love::AnimalMakeLove;
pub use animal_panic::AnimalPanic;
pub use charge_attack::ChargeAttack;
pub use count_down_cooldown_ticks::CountDownCooldownTicks;
pub use do_nothing::DoNothing;
pub use follow_temptation::FollowTemptation;
pub use gate::{GateBehavior, OrderPolicy, RunningPolicy, run_one, run_one_with_conditions};
pub use go_and_give_items_to_target::GoAndGiveItemsToTarget;
pub use look_at_target_sink::LookAtTargetSink;
pub use move_to_target_sink::MoveToTargetSink;
pub use one_shot::{OneShot, Trigger};
pub use random_look_around::RandomLookAround;
pub use shuffling_list::ShufflingList;
pub use swim::Swim;
pub use timed::{Behavior, DEFAULT_DURATION, Timed};

pub type PositionGetter = fn(&mut BrainTick<'_>) -> Option<Arc<dyn PositionTracker>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Stopped,
    Running,
}

pub trait BehaviorControl: Send + Sync {
    fn status(&self) -> Status;
    fn required_memories(&self) -> &[MemoryModuleId];
    fn try_start(&mut self, tick: &mut BrainTick<'_>) -> bool;
    fn tick_or_stop(&mut self, tick: &mut BrainTick<'_>);
    fn do_stop(&mut self, tick: &mut BrainTick<'_>);
    fn debug_string(&self) -> String;
}

pub(super) struct ActivityBehaviors {
    pub activity: pumpkin_data::environment_attribute::Activity,
    pub behaviors: Vec<Box<dyn BehaviorControl>>,
}

#[must_use]
pub fn required_memories_of(
    conditions: &[(MemoryModuleId, super::memory::MemoryStatus)],
) -> Box<[MemoryModuleId]> {
    conditions.iter().map(|(id, _)| *id).collect()
}

#[cfg(test)]
mod villager_effects_tests;
