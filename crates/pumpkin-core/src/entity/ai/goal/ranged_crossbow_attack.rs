use std::sync::Arc;

use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_util::Hand;

use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::mob::Mob;
use crate::entity::projectile::arrow::{ArrowEntity, ArrowPickup};
use crate::entity::{Entity, EntityBase};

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
    /// Vanilla crossbow charge duration (ticks).
    const CHARGE_DURATION: i32 = 25;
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

    /// Vanilla chooses the main hand first if both hands hold a crossbow.
    fn held_crossbow(mob: &dyn Mob) -> Option<(Hand, ItemStack)> {
        let equipment = mob
            .get_mob_entity()
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        [
            (Hand::Right, &EquipmentSlot::MAIN_HAND),
            (Hand::Left, &EquipmentSlot::OFF_HAND),
        ]
        .into_iter()
        .find_map(|(hand, slot)| {
            let stack = equipment.equipment.get(slot)?;
            (stack.item == &Item::CROSSBOW).then(|| (hand, stack.clone()))
        })
    }

    fn shoot(mob: &dyn Mob, target: &Arc<dyn EntityBase>) {
        let Some((_, weapon)) = Self::held_crossbow(mob) else {
            return;
        };
        let entity = mob.get_entity();
        let world = entity.world.load();
        let world_full = entity.world.load_full();

        let mob_pos = entity.pos.load();
        let target_entity = target.get_entity();
        let target_pos = target_entity.pos.load();

        let arrow_entity = Entity::new(world.clone(), mob_pos, &EntityType::ARROW);
        let projectile = ItemStack::new(1, &Item::ARROW);
        let arrow = ArrowEntity::new_shot_with_weapon(
            arrow_entity,
            entity,
            &projectile,
            &weapon,
            ArrowPickup::Allowed,
        );
        arrow.set_pierce_level(
            crate::enchantment::EnchantmentHelper::process_projectile_piercing(&weapon, 0),
        );
        arrow.apply_on_projectile_spawned(&projectile);
        if entity.is_on_fire() {
            arrow.set_flame(true);
        }

        let dx = target_pos.x - mob_pos.x;
        let dy = (target_pos.y + f64::from(target_entity.entity_dimension.load().height) / 3.0)
            - arrow.entity.pos.load().y;
        let dz = target_pos.z - mob_pos.z;
        let horizontal_distance = dx.hypot(dz);

        let difficulty = world.level_info.load().difficulty as i32;
        let divergence = f64::from(14 - difficulty * 4);

        arrow.set_velocity(
            dx,
            horizontal_distance.mul_add(0.2, dy),
            dz,
            Self::ARROW_SPEED,
            divergence,
        );

        world.play_sound(Sound::ItemCrossbowShoot, SoundCategory::Hostile, &mob_pos);

        let arrow: Arc<dyn EntityBase> = Arc::new(arrow);
        let entity_id = entity.entity_id;
        if let Some(server) = world_full.server.upgrade() {
            let mut event =
                crate::plugin::api::events::entity::entity_shoot_bow::EntityShootBowEvent::new(
                    entity_id,
                    "minecraft:crossbow".to_string(),
                    1.0,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        world_full.spawn_entity(arrow);

        if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
            crossbow_mob.on_crossbow_attack_performed();
        }
    }
}

impl Goal for RangedCrossbowAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let target = mob.get_mob_entity().get_target().clone();
        let Some(target) = target else {
            return false;
        };
        if !target.get_entity().is_alive() {
            return false;
        }
        Self::held_crossbow(mob).is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let target = mob.get_mob_entity().get_target().clone();
        let Some(target) = target else {
            return false;
        };
        target.get_entity().is_alive() && Self::held_crossbow(mob).is_some()
    }

    fn start(&mut self, _mob: &dyn Mob) {
        self.state = CrossbowState::Uncharged;
        self.see_time = 0;
        self.attack_delay = 0;
        self.update_path_delay = 0;
        self.charge_ticks = 0;
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
            crossbow_mob.set_charging_crossbow(false);
        }
        mob.get_mob_entity().living_entity.clear_active_hand();
        self.state = CrossbowState::Uncharged;
        mob.get_mob_entity().steered().navigator().stop();
    }

    #[expect(clippy::too_many_lines)]
    fn tick(&mut self, mob: &dyn Mob) {
        let target = mob.get_mob_entity().get_target().clone();
        let Some(target) = target else {
            return;
        };

        let mob_pos = mob.get_entity().pos.load();
        let target_pos = target.get_entity().pos.load();
        let distance_sq = mob_pos.squared_distance_to_vec(&target_pos);

        let has_line_of_sight = mob.has_line_of_sight(target.get_entity());
        if has_line_of_sight {
            self.see_time += 1;
        } else {
            self.see_time = 0;
        }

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
                mob.get_mob_entity()
                    .steered()
                    .navigator()
                    .set_progress(NavigatorGoal {
                        current_progress: mob_pos,
                        destination: target_pos,
                        speed: move_speed,
                    });
                self.update_path_delay = 20 + rand::random_range(0..20);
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
                if !needs_to_move && let Some((hand, stack)) = Self::held_crossbow(mob) {
                    mob.get_mob_entity()
                        .living_entity
                        .set_active_hand(hand, stack, i32::MAX);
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
                self.charge_ticks += 1;
                if self.charge_ticks == 10 {
                    mob.get_entity().world.load().play_sound(
                        Sound::ItemCrossbowLoadingMiddle,
                        SoundCategory::Hostile,
                        &mob_pos,
                    );
                }
                if self.charge_ticks >= Self::CHARGE_DURATION {
                    mob.get_mob_entity().living_entity.clear_active_hand();
                    self.state = CrossbowState::Charged;
                    self.attack_delay = 20 + rand::random_range(0..20);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        ai::test_support, living::LivingEntity, mob::pillager::PillagerEntity,
        projectile::ProjectileHit,
    };
    use pumpkin_data::{Enchantment, data_component_impl::EnchantmentsImpl};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_world::chunk::ChunkData;
    use std::borrow::Cow;

    #[tokio::test]
    async fn pillager_charges_and_fires_the_crossbow_in_its_selected_hand()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let pos = Vector3::new(1.0, 64.0, 1.0);
        let mut sword = ItemStack::new(1, &Item::IRON_SWORD);
        sword.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![(&Enchantment::SHARPNESS, 5)]),
        });
        let mut piercing = ItemStack::new(1, &Item::CROSSBOW);
        piercing.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![(&Enchantment::PIERCING, 3)]),
        });

        for (main_hand, expected_hand, pierce_level) in [
            (sword, Hand::Left, 3),
            (ItemStack::new(1, &Item::CROSSBOW), Hand::Right, 0),
        ] {
            let pillager =
                PillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::PILLAGER));
            let mob = &pillager.mob_entity;
            mob.set_item_slot(&EquipmentSlot::MAIN_HAND, main_hand);
            mob.set_item_slot(&EquipmentSlot::OFF_HAND, piercing.clone());
            let target_pos = Vector3::new(1.0, 64.0, 5.0);
            let victim = Arc::new(LivingEntity::new(Entity::new(
                world.clone(),
                target_pos,
                &EntityType::VILLAGER,
            )));
            mob.set_target(Some(victim.clone()));

            let mut goal = RangedCrossbowAttackGoal::new(1.0, 8.0);
            assert!(goal.can_start(pillager.as_ref()));
            goal.start(pillager.as_ref());
            for _ in 0..5 {
                goal.tick(pillager.as_ref());
            }
            assert_eq!(
                *mob.living_entity
                    .active_hand
                    .lock()
                    .map_err(|e| e.to_string())?,
                Some(expected_hand)
            );

            // The goal waits up to 39 ticks after its 25-tick charge.
            let before = world.entities.load().len();
            for _ in 0..70 {
                goal.tick(pillager.as_ref());
                if world.entities.load().len() > before {
                    break;
                }
            }
            let entities = world.entities.load();
            assert_eq!(entities.len(), before + 1);
            let arrow = entities.last().expect("fired arrow");
            assert_eq!(arrow.get_entity().entity_type, &EntityType::ARROW);
            let mut nbt = NbtCompound::new();
            arrow.write_nbt(&mut nbt);
            assert_eq!(
                nbt.get_compound("weapon").and_then(|w| w.get_string("id")),
                Some("minecraft:crossbow")
            );
            assert_eq!(nbt.get_byte("PierceLevel"), Some(pierce_level));
            arrow
                .get_entity()
                .velocity
                .store(Vector3::new(1.0, 0.0, 0.0));
            let health = victim.health.load();
            arrow.on_hit(ProjectileHit::Entity {
                entity: victim.clone(),
                hit_pos: target_pos,
                normal: Vector3::new(-1.0, 0.0, 0.0),
            });
            assert_eq!(health - victim.health.load(), 2.0);
        }
        world.level.shutdown().await;
        Ok(())
    }
}
