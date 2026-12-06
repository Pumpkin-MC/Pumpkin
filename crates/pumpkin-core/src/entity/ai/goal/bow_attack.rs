use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_inventory::entity_equipment::EntityEquipment;
use pumpkin_util::{Difficulty, Hand};
use rand::RngExt;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::mob::Mob;
use crate::entity::projectile::arrow::{ArrowEntity, ArrowPickup};
use crate::entity::{Entity, EntityBase};
use crate::item::items::bow::BowItem;

/// Ranged bow attack used by skeletons and their variants.
/// Mirrors vanilla `RangedBowAttackGoal`: the mob keeps its distance, draws the bow
/// and releases an arrow once it has been drawn long enough.
pub struct BowAttackGoal {
    goal_control: Controls,
    speed: f64,
    hard_attack_interval: i32,
    attack_interval: i32,
    /// Set by [`Self::reassess`], like vanilla `setMinAttackInterval`.
    min_attack_interval: Option<i32>,
    /// The equipment the last reassess saw, standing in for vanilla `onEquipItem`.
    equipment: Option<EntityEquipment>,
    squared_range: f64,
    attack_time: i32,
    see_time: i32,
    strafing_clockwise: bool,
    strafing_backwards: bool,
    strafing_time: i32,
    draw_ticks: i32,
}

impl BowAttackGoal {
    /// Ticks the bow has to be drawn before the arrow is released.
    const DRAW_TIME: i32 = 20;
    /// Vanilla arrow speed for mob shots.
    const ARROW_SPEED: f64 = 1.6;

    /// `hard_attack_interval` applies on Hard and `attack_interval` otherwise, as vanilla
    /// `reassessWeaponGoal` picks `getHardAttackInterval` or `getAttackInterval`.
    #[must_use]
    pub fn new(speed: f64, hard_attack_interval: i32, attack_interval: i32, range: f32) -> Self {
        Self {
            goal_control: Controls::MOVE | Controls::LOOK,
            speed,
            hard_attack_interval,
            attack_interval,
            min_attack_interval: None,
            equipment: None,
            squared_range: f64::from(range * range),
            attack_time: -1,
            see_time: 0,
            strafing_clockwise: false,
            strafing_backwards: false,
            strafing_time: -1,
            draw_ticks: 0,
        }
    }

    /// Vanilla `ProjectileUtil.getWeaponHoldingHand`: the main hand if it has a bow, else the off hand.
    fn bow_hand(mob: &dyn Mob) -> (Hand, ItemStack) {
        let equipment = mob
            .get_mob_entity()
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let main_hand = equipment.get(&EquipmentSlot::MAIN_HAND);
        if main_hand.item.id == Item::BOW.id {
            (Hand::Right, main_hand)
        } else {
            (Hand::Left, equipment.get(&EquipmentSlot::OFF_HAND))
        }
    }

    /// Vanilla `Mob.isHolding(Items.BOW)`, which checks both hands.
    #[must_use]
    pub fn is_holding_bow(mob: &dyn Mob) -> bool {
        Self::bow_hand(mob).1.item.id == Item::BOW.id
    }

    /// Vanilla `Monster.getProjectile` for a bow: a held arrow, off hand first, else a plain arrow.
    fn held_projectile(mob: &dyn Mob) -> ItemStack {
        let equipment = mob
            .get_mob_entity()
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        [EquipmentSlot::OFF_HAND, EquipmentSlot::MAIN_HAND]
            .iter()
            .map(|slot| equipment.get(slot))
            .find(|stack| stack.item.has_tag(&tag::Item::MINECRAFT_ARROWS))
            .map_or_else(
                || ItemStack::new(1, &Item::ARROW),
                |stack| stack.copy_with_count(1),
            )
    }

    fn equipment(mob: &dyn Mob) -> EntityEquipment {
        mob.get_mob_entity()
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn equipment_changed(&self, mob: &dyn Mob) -> bool {
        let Some(seen) = &self.equipment else {
            return false;
        };
        let current = Self::equipment(mob);
        seen.equipment
            .keys()
            .chain(current.equipment.keys())
            .any(|slot| {
                let mut now = current.get(slot);
                let mut before = seen.get(slot);
                if before.is_damageable() && before.item == now.item {
                    before.set_damage(0);
                    now.set_damage(0);
                }
                !before.are_equal(&now)
            })
    }

    /// Vanilla `AbstractSkeleton.reassessWeaponGoal`: the interval is fixed by the difficulty at
    /// that moment and kept until the equipment changes.
    fn reassess(&mut self, mob: &dyn Mob) {
        self.equipment = Some(Self::equipment(mob));
        let hard = mob.get_entity().world.load().level_info.load().difficulty == Difficulty::Hard;
        self.min_attack_interval = Some(if hard {
            self.hard_attack_interval
        } else {
            self.attack_interval
        });
    }

    fn is_using_item(mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .living_entity
            .item_use_time
            .load(Ordering::Relaxed)
            > 0
    }

    fn stop_drawing(&mut self, mob: &dyn Mob) {
        if Self::is_using_item(mob) {
            mob.get_mob_entity().living_entity.clear_active_hand();
        }
        self.draw_ticks = 0;
    }

    /// Spawns the arrow, matching vanilla `AbstractSkeleton::performRangedAttack`.
    fn shoot(mob: &dyn Mob, target: &Arc<dyn EntityBase>, power: f32) {
        let entity = mob.get_entity();
        let world = entity.world.load();
        let world_full = entity.world.load_full();

        let projectile = Self::held_projectile(mob);
        let bow_item = Self::bow_hand(mob).1;
        let arrow_entity = Entity::new(
            world.clone(),
            entity.pos.load(),
            ArrowEntity::entity_type_for_item(projectile.item),
        );
        let arrow = ArrowEntity::new_shot_with_weapon(
            arrow_entity,
            entity,
            &projectile,
            &bow_item,
            ArrowPickup::Disallowed,
        );

        // Vanilla scales base damage with power and world difficulty
        let difficulty = world.level_info.load().difficulty as i32;
        arrow.set_base_damage_from_mob(f64::from(power), difficulty);
        let arrow = mob.get_arrow(arrow);

        arrow.set_base_damage(crate::enchantment::EnchantmentHelper::modify_damage(
            &bow_item,
            arrow.get_base_damage(),
        ));
        arrow.punch_level.store(
            crate::enchantment::EnchantmentHelper::modify_knockback(&bow_item, 0.0) as u8,
            Ordering::Relaxed,
        );
        arrow.apply_on_projectile_spawned(&projectile);

        let mob_pos = entity.pos.load();
        let target_entity = target.get_entity();
        let target_pos = target_entity.pos.load();

        let dx = target_pos.x - mob_pos.x;
        let dy = (target_pos.y + f64::from(target_entity.entity_dimension.load().height) / 3.0)
            - arrow.entity.pos.load().y;
        let dz = target_pos.z - mob_pos.z;
        let horizontal_distance = dx.hypot(dz);

        // Vanilla scales the spread with the world difficulty: 14 - difficulty * 4.
        let divergence = f64::from(14 - difficulty * 4);

        arrow.set_velocity(
            dx,
            horizontal_distance.mul_add(0.2, dy),
            dz,
            Self::ARROW_SPEED,
            divergence,
        );

        let arrow: Arc<dyn EntityBase> = Arc::new(arrow);
        let entity_id = entity.entity_id;
        if let Some(server) = world_full.server.upgrade() {
            let mut event =
                crate::plugin::api::events::entity::entity_shoot_bow::EntityShootBowEvent::new(
                    entity_id,
                    "minecraft:bow".to_string(),
                    power,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        world_full.spawn_entity(arrow);

        let pitch = 1.0 / mob.get_random().random::<f32>().mul_add(0.4, 0.8);
        mob.play_entity_sound(Sound::EntitySkeletonShoot, 1.0, pitch);
    }
}

impl Goal for BowAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if !Self::is_holding_bow(mob) {
            self.equipment = None;
            return false;
        }
        mob.get_mob_entity().get_target().is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        // Equipping any slot makes vanilla remove and re-add the goal, which stops it.
        if self.equipment_changed(mob) {
            return false;
        }
        let navigating = !mob.is_navigator_idle();
        (self.can_start(mob) || navigating) && Self::is_holding_bow(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if self.min_attack_interval.is_none()
            || self.equipment.is_none()
            || self.equipment_changed(mob)
        {
            self.reassess(mob);
        }
        mob.get_mob_entity().set_attacking(true);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if !Self::is_holding_bow(mob) {
            self.equipment = None;
        }
        mob.get_mob_entity().set_attacking(false);
        self.see_time = 0;
        self.attack_time = -1;
        self.stop_drawing(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let target = mob.get_mob_entity().get_target().clone();
        let Some(target) = target else {
            return;
        };

        let mob_pos = mob.get_entity().pos.load();
        let target_pos = target.get_entity().pos.load();
        let distance_sq = mob_pos.squared_distance_to_vec(&target_pos);

        let has_line_of_sight = mob.has_line_of_sight(target.get_entity());
        if has_line_of_sight != (self.see_time > 0) {
            self.see_time = 0;
        }
        if has_line_of_sight {
            self.see_time += 1;
        } else {
            self.see_time -= 1;
        }

        {
            let steered = mob.get_mob_entity().steered();
            let mut navigator = steered.navigator();
            if distance_sq <= self.squared_range && self.see_time >= 20 {
                navigator.stop();
                self.strafing_time += 1;
            } else {
                navigator.set_progress(NavigatorGoal {
                    current_progress: mob_pos,
                    destination: target_pos,
                    speed: self.speed,
                });
                self.strafing_time = -1;
            }
        }

        if self.strafing_time >= 20 {
            if mob.get_random().random::<f32>() < 0.3 {
                self.strafing_clockwise = !self.strafing_clockwise;
            }
            if mob.get_random().random::<f32>() < 0.3 {
                self.strafing_backwards = !self.strafing_backwards;
            }
            self.strafing_time = 0;
        }

        if self.strafing_time > -1 {
            if distance_sq > self.squared_range * 0.75 {
                self.strafing_backwards = false;
            } else if distance_sq < self.squared_range * 0.25 {
                self.strafing_backwards = true;
            }
            mob.get_mob_entity().steered().move_control().strafe(
                if self.strafing_backwards { -0.5 } else { 0.5 },
                if self.strafing_clockwise { 0.5 } else { -0.5 },
            );
            if let Some(vehicle) = mob
                .get_mob_entity()
                .steered()
                .vehicle()
                .and_then(EntityBase::get_mob)
            {
                vehicle
                    .get_mob_entity()
                    .look_at(target.get_entity(), 30.0, 30.0);
            }
            mob.get_mob_entity()
                .look_at(target.get_entity(), 30.0, 30.0);
        } else {
            mob.get_mob_entity()
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look_at_entity_with_range(&target, 30.0, 30.0);
        }

        if Self::is_using_item(mob) {
            // Own counter for vanilla `getTicksUsingItem`: Pumpkin counts item use down after the
            // AI step, so reading `item_use_time` here would fire one tick late. It keeps
            // counting while sight is lost, like vanilla.
            self.draw_ticks += 1;
            if !has_line_of_sight && self.see_time < -60 {
                self.stop_drawing(mob);
            } else if has_line_of_sight && self.draw_ticks >= Self::DRAW_TIME {
                let power = BowItem::get_power_for_time(self.draw_ticks);
                self.stop_drawing(mob);
                Self::shoot(mob, &target, power);
                self.attack_time = self.min_attack_interval.unwrap_or(self.attack_interval);
            }
        } else {
            self.attack_time -= 1;
            if self.attack_time <= 0 && self.see_time >= -60 {
                let (hand, stack) = Self::bow_hand(mob);
                mob.get_mob_entity().living_entity.set_active_hand(
                    hand,
                    stack,
                    BowItem::USE_DURATION,
                );
                self.draw_ticks = 0;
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
