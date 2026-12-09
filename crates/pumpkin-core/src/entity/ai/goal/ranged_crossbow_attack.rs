use std::sync::Arc;

use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_util::Hand;
use rand::RngExt;

use crate::entity::EntityBase;
use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::living::LivingEntity;
use crate::entity::mob::Mob;
use crate::item::items::crossbow::CrossbowItem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrossbowState {
    Uncharged,
    Charging,
    Charged,
    ReadyToAttack,
}

/// Ranged crossbow attack used by Pillagers, Piglins, and other mobs.
/// Mirrors vanilla `RangedCrossbowAttackGoal`.
pub struct RangedCrossbowAttackGoal {
    goal_control: Controls,
    speed: f64,
    squared_range: f64,
    state: CrossbowState,
    see_time: i32,
    attack_delay: i32,
    update_path_delay: i32,
    charge_ticks: i32,
}

impl RangedCrossbowAttackGoal {
    /// Vanilla arrow speed for crossbow shots.
    const ARROW_SPEED: f64 = 1.6;

    #[must_use]
    pub fn new(speed: f64, range: f32) -> Self {
        Self {
            goal_control: Controls::MOVE | Controls::LOOK,
            speed,
            squared_range: f64::from(range * range),
            state: CrossbowState::Uncharged,
            see_time: 0,
            attack_delay: 0,
            update_path_delay: 0,
            charge_ticks: 0,
        }
    }

    fn crossbow_hand(mob: &dyn Mob) -> Option<(Hand, ItemStack)> {
        let equipment = mob
            .get_mob_entity()
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let main = equipment.get(&EquipmentSlot::MAIN_HAND);
        if main.item.id == Item::CROSSBOW.id {
            return Some((Hand::Right, main));
        }
        let off = equipment.get(&EquipmentSlot::OFF_HAND);
        if off.item.id == Item::CROSSBOW.id {
            return Some((Hand::Left, off));
        }
        None
    }

    fn valid_target(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
        mob.get_mob_entity().get_target().filter(|target| {
            target
                .get_living_entity()
                .map_or_else(|| target.get_entity().is_alive(), LivingEntity::is_alive)
        })
    }

    fn shoot(mob: &dyn Mob, target: &Arc<dyn EntityBase>) {
        CrossbowItem::perform_mob_crossbow_attack(mob, target.as_ref(), Self::ARROW_SPEED as f32);
    }
}

impl Goal for RangedCrossbowAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        Self::valid_target(mob).is_some() && Self::crossbow_hand(mob).is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        Self::valid_target(mob).is_some()
            && (self.can_start(mob) || !mob.get_mob_entity().steered().navigator().is_done())
            && Self::crossbow_hand(mob).is_some()
    }

    fn start(&mut self, _mob: &dyn Mob) {
        self.state = CrossbowState::Uncharged;
        self.see_time = 0;
        self.attack_delay = 0;
        self.update_path_delay = 0;
        self.charge_ticks = 0;
    }

    fn stop(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().set_attacking(false);
        mob.get_mob_entity().set_target(None);
        self.see_time = 0;
        if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
            crossbow_mob.set_charging_crossbow(false);
        }
        mob.get_mob_entity().set_attacking(false);
        mob.get_mob_entity().living_entity.clear_active_hand();
        self.state = CrossbowState::Uncharged;
        self.charge_ticks = 0;
        mob.get_mob_entity().steered().navigator().stop();
    }

    #[expect(clippy::too_many_lines)]
    fn tick(&mut self, mob: &dyn Mob) {
        let Some(target) = Self::valid_target(mob) else {
            return;
        };

        let mob_pos = mob.get_entity().pos.load();
        let target_pos = target.get_entity().pos.load();
        let distance_sq = mob_pos.squared_distance_to_vec(&target_pos);

        let has_line_of_sight = mob.has_line_of_sight(target.get_entity());
        if has_line_of_sight != (self.see_time > 0) {
            self.see_time = 0;
        }
        self.see_time += if has_line_of_sight { 1 } else { -1 };

        let needs_to_move =
            (distance_sq > self.squared_range || self.see_time < 5) && self.attack_delay == 0;

        if needs_to_move {
            self.update_path_delay -= 1;
            if self.update_path_delay <= 0 {
                let move_speed = if self.state == CrossbowState::Uncharged {
                    self.speed
                } else {
                    self.speed * 0.5
                };
                let steered = mob.get_mob_entity().steered();
                let mut navigator = steered.navigator();
                if let Some(living) = target.get_living_entity() {
                    navigator.move_to_entity(
                        living,
                        move_speed,
                        &steered.mob_entity().living_entity,
                    );
                } else {
                    navigator.set_progress(NavigatorGoal {
                        current_progress: mob_pos,
                        destination: target_pos,
                        speed: move_speed,
                    });
                }
                self.update_path_delay = mob.get_random().random_range(20..=40);
            }
        } else {
            self.update_path_delay = 0;
            mob.get_mob_entity().steered().navigator().stop();
        }

        mob.get_mob_entity()
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_entity_with_range(&target, 30.0, 30.0);

        match self.state {
            CrossbowState::Uncharged => {
                if !needs_to_move && let Some((hand, stack)) = Self::crossbow_hand(mob) {
                    mob.get_mob_entity().living_entity.set_active_hand(
                        hand,
                        stack,
                        CrossbowItem::USE_DURATION,
                    );
                    self.state = CrossbowState::Charging;
                    self.charge_ticks = 0;
                    if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
                        crossbow_mob.set_charging_crossbow(true);
                    }
                    mob.get_entity().world.load().play_sound(
                        Sound::ItemCrossbowLoadingStart,
                        SoundCategory::Hostile,
                        &mob_pos,
                    );
                }
            }
            CrossbowState::Charging => {
                let charge_duration = Self::crossbow_hand(mob)
                    .map_or(25, |(_, stack)| CrossbowItem::get_charge_duration(&stack));
                self.charge_ticks += 1;
                if self.charge_ticks == 10 {
                    mob.get_entity().world.load().play_sound(
                        Sound::ItemCrossbowLoadingMiddle,
                        SoundCategory::Hostile,
                        &mob_pos,
                    );
                }
                if self.charge_ticks >= charge_duration {
                    mob.get_mob_entity().living_entity.clear_active_hand();
                    self.state = CrossbowState::Charged;
                    self.attack_delay = 20 + mob.get_random().random_range(0..20);
                    if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
                        crossbow_mob.set_charging_crossbow(false);
                    }
                    mob.get_entity().world.load().play_sound(
                        Sound::ItemCrossbowLoadingEnd,
                        SoundCategory::Hostile,
                        &mob_pos,
                    );
                }
            }
            CrossbowState::Charged => {
                self.attack_delay -= 1;
                if self.attack_delay <= 0 {
                    self.state = CrossbowState::ReadyToAttack;
                }
            }
            CrossbowState::ReadyToAttack => {
                if has_line_of_sight {
                    Self::shoot(mob, &target);
                    self.state = CrossbowState::Uncharged;
                }
            }
        }
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}
