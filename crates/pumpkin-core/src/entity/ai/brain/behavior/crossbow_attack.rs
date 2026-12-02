use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::Hand;
use rand::RngExt;

use super::super::BrainTick;
use super::super::memory::{MemoryModuleId, MemoryStatus, types};
use super::{Behavior, Timed, utils};
use crate::entity::mob::Mob;
use crate::item::items::crossbow::CrossbowItem;

const TIMEOUT: i32 = 1200;

const ENTRY_CONDITIONS: [(MemoryModuleId, MemoryStatus); 2] = [
    (types::LOOK_TARGET.id(), MemoryStatus::Registered),
    (types::ATTACK_TARGET.id(), MemoryStatus::ValuePresent),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum CrossbowState {
    Uncharged,
    Charging,
    Charged,
    ReadyToAttack,
}

pub struct CrossbowAttack {
    state: CrossbowState,
    attack_delay: i32,
}

impl Default for CrossbowAttack {
    fn default() -> Self {
        Self {
            state: CrossbowState::Uncharged,
            attack_delay: 0,
        }
    }
}

impl CrossbowAttack {
    #[must_use]
    pub fn behavior() -> Timed<Self> {
        Timed::new(Self::default())
    }

    fn holding_crossbow(mob: &dyn Mob) -> Option<(Hand, ItemStack)> {
        let living = &mob.get_mob_entity().living_entity;
        let main_hand = living.held_item(mob);
        if main_hand.item.id == Item::CROSSBOW.id {
            return Some((Hand::Right, main_hand));
        }
        let off_hand = living.off_hand_item(mob);
        if off_hand.item.id == Item::CROSSBOW.id {
            return Some((Hand::Left, off_hand));
        }
        None
    }

    fn is_using_item(mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .living_entity
            .item_use_time
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
    }
}

impl Behavior for CrossbowAttack {
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        &ENTRY_CONDITIONS
    }

    fn min_duration(&self) -> i32 {
        TIMEOUT
    }

    fn max_duration(&self) -> i32 {
        TIMEOUT
    }

    fn check_extra_start_conditions(&mut self, tick: &mut BrainTick<'_>) -> bool {
        let Some(target) = tick.state.get(types::ATTACK_TARGET) else {
            return false;
        };
        Self::holding_crossbow(tick.mob).is_some()
            && utils::entity_is_visible(&tick.visibility(), target.as_ref())
            && utils::is_within_attack_range_with_margin(tick.mob, target.as_ref(), 0)
    }

    fn can_still_use(&mut self, tick: &mut BrainTick<'_>) -> bool {
        tick.state.has_memory_value(types::ATTACK_TARGET.id())
            && self.check_extra_start_conditions(tick)
    }

    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() else {
            return;
        };
        utils::look_at_entity(tick.state, target.clone());

        let mob = tick.mob;
        let living = &mob.get_mob_entity().living_entity;

        match self.state {
            CrossbowState::Uncharged => {
                let Some((hand, stack)) = Self::holding_crossbow(mob) else {
                    return;
                };
                living.set_active_hand(hand, stack, CrossbowItem::USE_DURATION);
                self.state = CrossbowState::Charging;
                if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
                    crossbow_mob.set_charging_crossbow(true);
                }
            }
            CrossbowState::Charging => {
                if !Self::is_using_item(mob) {
                    self.state = CrossbowState::Uncharged;
                    return;
                }
                let remaining = living
                    .item_use_time
                    .load(std::sync::atomic::Ordering::Relaxed);
                let pull_time = CrossbowItem::USE_DURATION - remaining;
                let use_item = living
                    .item_in_use
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                // Vanilla plays these from `CrossbowItem.onUseTick`, which Pumpkin only runs
                // for players.
                let pos = mob.get_entity().pos.load();
                if let Some(stack) = &use_item {
                    CrossbowItem::play_charging_progress_sounds(tick.world, &pos, stack, pull_time);
                }
                if let Some(mut stack) = use_item
                    && pull_time >= CrossbowItem::get_charge_duration(&stack)
                {
                    if CrossbowItem::load_mob_default_projectiles(&mut stack) {
                        CrossbowItem::play_loading_end_sound(tick.world, &pos, mob.sound_source());
                        let slot = match *living
                            .active_hand
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                        {
                            Some(Hand::Left) => EquipmentSlot::OFF_HAND,
                            _ => EquipmentSlot::MAIN_HAND,
                        };
                        living
                            .entity_equipment
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .put(&slot, stack.clone());
                        living.send_equipment_changes(&[(slot, stack)]);
                    }
                    living.clear_active_hand();
                    self.state = CrossbowState::Charged;
                    self.attack_delay = 20 + mob.get_random().random_range(0..20);
                    if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
                        crossbow_mob.set_charging_crossbow(false);
                    }
                }
            }
            CrossbowState::Charged => {
                self.attack_delay -= 1;
                if self.attack_delay <= 0 {
                    self.state = CrossbowState::ReadyToAttack;
                }
            }
            CrossbowState::ReadyToAttack => {
                tick.defer(move |mob| {
                    if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
                        crossbow_mob.perform_ranged_attack(mob, target.as_ref(), 1.0);
                    }
                });
                self.state = CrossbowState::Uncharged;
            }
        }
    }

    fn stop(&mut self, tick: &mut BrainTick<'_>, _timed_out: bool) {
        let living = &tick.mob.get_mob_entity().living_entity;
        if Self::is_using_item(tick.mob) {
            living.clear_active_hand();
        }
        if let Some(crossbow_mob) = tick.mob.as_crossbow_attack_mob() {
            crossbow_mob.set_charging_crossbow(false);
        }
        // Vanilla keeps the state, so a charged crossbow still fires after a short break.
    }

    fn debug_name(&self) -> &'static str {
        "CrossbowAttack"
    }
}
