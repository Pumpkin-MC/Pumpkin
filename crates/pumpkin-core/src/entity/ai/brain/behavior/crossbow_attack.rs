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

enum ChargeStep {
    Invalid,
    Continue(ItemStack),
    Completed {
        updated: Option<(EquipmentSlot, ItemStack)>,
        sound_stack: ItemStack,
    },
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

    fn has_charged_crossbow(mob: &dyn Mob) -> bool {
        Self::holding_crossbow(mob).is_some_and(|(_, stack)| CrossbowItem::is_charged(&stack))
    }

    fn is_using_item(mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .living_entity
            .item_use_time
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
    }

    fn tick_charging(&mut self, world: &crate::world::World, mob: &dyn Mob) {
        let living = &mob.get_mob_entity().living_entity;
        if !Self::is_using_item(mob) {
            self.state = CrossbowState::Uncharged;
            return;
        }
        let remaining = living
            .item_use_time
            .load(std::sync::atomic::Ordering::Relaxed);
        let pull_time = CrossbowItem::USE_DURATION - remaining;
        let active_hand = *living
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = match active_hand {
            Some(Hand::Left) => EquipmentSlot::OFF_HAND,
            Some(Hand::Right) => EquipmentSlot::MAIN_HAND,
            None => {
                living.clear_active_hand();
                self.state = CrossbowState::Uncharged;
                if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
                    crossbow_mob.set_charging_crossbow(false);
                }
                return;
            }
        };
        let use_item = living
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(used) = use_item.filter(|item| !item.is_empty()) else {
            living.clear_active_hand();
            self.state = CrossbowState::Uncharged;
            return;
        };

        // Read and update the live stack in the active slot instead of writing a stale
        // `item_in_use` snapshot back over a replacement item (vanilla `releaseUsingItem`).
        let step = {
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut current = equipment.get(&slot);
            if current.is_empty()
                || current.item.id != used.item.id
                || current.item.id != Item::CROSSBOW.id
            {
                ChargeStep::Invalid
            } else if pull_time >= CrossbowItem::get_charge_duration(&current) {
                let loaded = !CrossbowItem::is_charged(&current)
                    && CrossbowItem::load_mob_default_projectiles(&mut current);
                let sound_stack = current.clone();
                if loaded {
                    equipment.put(&slot, current.clone());
                }
                ChargeStep::Completed {
                    updated: loaded.then_some((slot, current)),
                    sound_stack,
                }
            } else {
                ChargeStep::Continue(current)
            }
        };

        let pos = mob.get_entity().pos.load();
        match step {
            ChargeStep::Invalid => {
                living.clear_active_hand();
                self.state = CrossbowState::Uncharged;
                if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
                    crossbow_mob.set_charging_crossbow(false);
                }
            }
            ChargeStep::Continue(current) => {
                // Vanilla plays these from `CrossbowItem.onUseTick`, which Pumpkin only runs
                // for players.
                CrossbowItem::play_charging_progress_sounds(world, &pos, &current, pull_time);
                *living
                    .item_in_use
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(current);
            }
            ChargeStep::Completed {
                updated,
                sound_stack,
            } => {
                CrossbowItem::play_charging_progress_sounds(world, &pos, &sound_stack, pull_time);
                if let Some((slot, stack)) = updated {
                    CrossbowItem::play_loading_end_sound(world, &pos, mob.sound_source());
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
            CrossbowState::Charging => self.tick_charging(tick.world, mob),
            CrossbowState::Charged => {
                if !Self::has_charged_crossbow(mob) {
                    self.state = CrossbowState::Uncharged;
                    self.attack_delay = 0;
                    return;
                }
                self.attack_delay -= 1;
                if self.attack_delay <= 0 {
                    self.state = CrossbowState::ReadyToAttack;
                }
            }
            CrossbowState::ReadyToAttack => {
                if !Self::has_charged_crossbow(mob) {
                    self.state = CrossbowState::Uncharged;
                    return;
                }
                tick.defer(move |mob| {
                    if Self::has_charged_crossbow(mob)
                        && let Some(crossbow_mob) = mob.as_crossbow_attack_mob()
                    {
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

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use pumpkin_data::Enchantment;
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{
        ChargedProjectilesImpl, DataComponentImpl, EnchantmentsImpl,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;

    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::brain::BrainState;
    use crate::entity::ai::brain::memory::NearestVisibleLivingEntities;
    use crate::entity::ai::test_support::world_in_dimension;
    use crate::entity::mob::piglin::PiglinEntity;
    use crate::entity::passive::cow::CowEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn charging_completion_preserves_replacement_crossbow_and_ignores_non_crossbow()
    -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let piglin = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        let target: Arc<dyn crate::entity::EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4.5, 64.0, 0.5),
            &EntityType::COW,
        ));

        let mut old_crossbow = ItemStack::new(1, &Item::CROSSBOW);
        old_crossbow.set_damage(120);
        piglin
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, old_crossbow);

        let mut replacement = ItemStack::new(1, &Item::CROSSBOW);
        replacement.patch.push((
            DataComponent::Enchantments,
            Some(
                EnchantmentsImpl {
                    enchantment: Cow::Owned(vec![
                        (&Enchantment::MULTISHOT, 1),
                        (&Enchantment::QUICK_CHARGE, 2),
                    ]),
                }
                .to_dyn(),
            ),
        ));

        let mut state = BrainState::default();
        state.memories.register(types::LOOK_TARGET.id());
        state.memories.register(types::ATTACK_TARGET.id());
        state
            .memories
            .register(types::NEAREST_VISIBLE_LIVING_ENTITIES.id());
        state.set(types::ATTACK_TARGET, Arc::clone(&target));
        state.set(
            types::NEAREST_VISIBLE_LIVING_ENTITIES,
            NearestVisibleLivingEntities::new(vec![Arc::clone(&target)]),
        );

        let mut behavior = CrossbowAttack::default();
        let mut tick = BrainTick {
            state: &mut state,
            world: &world,
            mob: piglin.as_ref(),
            time: 0,
        };
        assert!(behavior.check_extra_start_conditions(&mut tick));
        behavior.tick(&mut tick);
        assert!(CrossbowAttack::is_using_item(piglin.as_ref()));

        // Swap the held crossbow mid-charge and finish past Quick Charge II duration (15 ticks).
        piglin
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, replacement);
        piglin
            .mob_entity
            .living_entity
            .item_use_time
            .store(CrossbowItem::USE_DURATION - 15, Ordering::Relaxed);
        behavior.tick(&mut tick);

        let finished = piglin.main_hand_item();
        assert_eq!(finished.get_damage(), 0);
        assert_eq!(finished.get_enchantment_level(&Enchantment::MULTISHOT), 1);
        let charged = finished
            .get_data_component::<ChargedProjectilesImpl>()
            .ok_or("Replacement crossbow should be loaded")?;
        assert_eq!(charged.projectiles.len(), 3);

        // Replacing the charging main-hand crossbow with a sword must not overwrite the sword.
        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::CROSSBOW),
        );
        piglin
            .mob_entity
            .set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::new(1, &Item::CROSSBOW));
        let mut restart_behavior = CrossbowAttack::default();
        let mut tick2 = BrainTick {
            state: &mut state,
            world: &world,
            mob: piglin.as_ref(),
            time: 2,
        };
        restart_behavior.tick(&mut tick2);
        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::GOLDEN_SWORD),
        );
        piglin
            .mob_entity
            .living_entity
            .item_use_time
            .store(CrossbowItem::USE_DURATION - 25, Ordering::Relaxed);
        restart_behavior.tick(&mut tick2);

        assert_eq!(piglin.main_hand_item().item.id, Item::GOLDEN_SWORD.id);
        assert!(!CrossbowAttack::is_using_item(piglin.as_ref()));

        world.level.shutdown().await;
        Ok(())
    }

    fn tick_and_flush(
        behavior: &mut CrossbowAttack,
        state: &mut BrainState,
        world: &Arc<crate::world::World>,
        piglin: &PiglinEntity,
        time: i64,
    ) {
        let mut tick = BrainTick {
            state,
            world,
            mob: piglin,
            time,
        };
        behavior.tick(&mut tick);
        for effect in state.effects.drain(..) {
            let _ = effect(piglin);
        }
    }

    fn spawned_arrows(world: &crate::world::World) -> usize {
        world
            .entities
            .load()
            .iter()
            .filter(|e| e.get_entity().entity_type == &EntityType::ARROW)
            .count()
    }

    #[tokio::test]
    async fn uncharged_replacement_recharges_while_interrupted_charged_crossbow_still_fires()
    -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let piglin = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        let target: Arc<dyn crate::entity::EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::CROSSBOW),
        );

        let mut state = BrainState::default();
        state.memories.register(types::LOOK_TARGET.id());
        state.memories.register(types::ATTACK_TARGET.id());
        state
            .memories
            .register(types::NEAREST_VISIBLE_LIVING_ENTITIES.id());
        state.set(types::ATTACK_TARGET, Arc::clone(&target));
        state.set(
            types::NEAREST_VISIBLE_LIVING_ENTITIES,
            NearestVisibleLivingEntities::new(vec![Arc::clone(&target)]),
        );

        let mut behavior = CrossbowAttack::default();
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 0);
        piglin
            .mob_entity
            .living_entity
            .item_use_time
            .store(CrossbowItem::USE_DURATION - 25, Ordering::Relaxed);
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 0);

        // Replace with an uncharged crossbow just as delay reaches ReadyToAttack.
        behavior.attack_delay = 1;
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 1);
        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::CROSSBOW),
        );
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 2);
        assert_eq!(spawned_arrows(&world), 0);

        // Next tick starts charging the uncharged replacement instead of shooting.
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 3);
        assert!(CrossbowAttack::is_using_item(piglin.as_ref()));

        // Completing charge, stopping (`interrupted`), and resuming with a charged crossbow fires.
        piglin
            .mob_entity
            .living_entity
            .item_use_time
            .store(CrossbowItem::USE_DURATION - 25, Ordering::Relaxed);
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 4);
        let mut stop_tick = BrainTick {
            state: &mut state,
            world: &world,
            mob: piglin.as_ref(),
            time: 4,
        };
        behavior.stop(&mut stop_tick, false);
        behavior.attack_delay = 1;
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 4);
        tick_and_flush(&mut behavior, &mut state, &world, &piglin, 4);
        assert_eq!(spawned_arrows(&world), 1);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn missing_active_hand_during_charge_clears_without_deadlock() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let piglin = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::CROSSBOW),
        );

        let mut behavior = CrossbowAttack {
            state: CrossbowState::Charging,
            attack_delay: 0,
        };
        piglin
            .mob_entity
            .living_entity
            .item_use_time
            .store(CrossbowItem::USE_DURATION - 5, Ordering::Relaxed);
        piglin.set_charging_crossbow(true);

        behavior.tick_charging(&world, piglin.as_ref());

        assert!(behavior.state == CrossbowState::Uncharged);
        assert!(!CrossbowAttack::is_using_item(piglin.as_ref()));
        assert!(!piglin.is_charging_crossbow.load(Ordering::Relaxed));

        world.level.shutdown().await;
        Ok(())
    }
}
