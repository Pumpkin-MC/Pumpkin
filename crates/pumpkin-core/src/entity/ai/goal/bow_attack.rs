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

/// Ranged bow attack used by skeletons and illusioners.
/// Mirrors vanilla `RangedBowAttackGoal`: the mob keeps its distance, draws the bow
/// and releases an arrow once it has been drawn long enough.
pub struct BowAttackGoal {
    goal_control: Controls,
    speed: f64,
    /// Skeletons reassess their interval when equipment changes.
    skeleton_hard_interval: Option<i32>,
    attack_interval: i32,
    min_attack_interval: i32,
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
            skeleton_hard_interval: Some(hard_attack_interval),
            ..Self::fixed_interval(speed, attack_interval, range)
        }
    }

    /// Illusioners keep their registered bow goal and its interval when equipment changes.
    #[must_use]
    pub(crate) fn fixed_interval(speed: f64, attack_interval: i32, range: f32) -> Self {
        Self {
            goal_control: Controls::MOVE | Controls::LOOK,
            speed,
            skeleton_hard_interval: None,
            attack_interval,
            min_attack_interval: attack_interval,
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
    fn reassess(&mut self, mob: &dyn Mob, hard_attack_interval: i32) {
        self.equipment = Some(Self::equipment(mob));
        let hard = mob.get_entity().world.load().level_info.load().difficulty == Difficulty::Hard;
        self.min_attack_interval = if hard {
            hard_attack_interval
        } else {
            self.attack_interval
        };
    }

    fn is_using_item(mob: &dyn Mob) -> bool {
        mob.get_mob_entity()
            .living_entity
            .item_use_time
            .load(Ordering::Relaxed)
            > 0
    }

    fn is_drawing_bow(&mut self, mob: &dyn Mob) -> bool {
        if !Self::is_using_item(mob) {
            return false;
        }
        let living = &mob.get_mob_entity().living_entity;
        let hand = *living
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if hand.is_some_and(|hand| living.get_stack_in_hand(mob, hand).item == &Item::BOW) {
            return true;
        }
        self.stop_drawing(mob);
        false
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
    fn tick_reach(
        &self,
        mob: &dyn Mob,
        running: bool,
    ) -> Option<crate::entity::ai::goal::GoalReach> {
        // Conservatively bail on the single tick where a drawn bow can release an arrow
        // (fires `EntityShootBowEvent` and spawns a projectile).
        if running && self.draw_ticks + 1 >= Self::DRAW_TIME {
            return None;
        }
        let mob_entity = mob.get_mob_entity();
        let mut links = Vec::new();
        let block_reads = if let Some(target) = mob_entity.get_target() {
            let target_entity = target.get_entity();
            links.push(target_entity.entity_id);
            let dist = mob_entity
                .living_entity
                .entity
                .pos
                .load()
                .squared_distance_to_vec(&target_entity.pos.load())
                .sqrt();
            if !dist.is_finite() {
                return None;
            }
            // `BowAttackGoal::tick` calls `has_line_of_sight` (capped at 128 blocks).
            dist.min(128.0)
        } else {
            0.0
        };
        Some(crate::entity::ai::goal::GoalReach {
            speed: self.speed,
            // `tick()` can request `strafe(±0.5, ±0.5)` which produces input magnitude `hypot(0.5, 0.5)`.
            min_input: 0.5f64.hypot(0.5),
            block_reads,
            links,
            ..crate::entity::ai::goal::GoalReach::default()
        })
    }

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
        let navigating = !mob.get_mob_entity().steered().navigator().is_done();
        (self.can_start(mob) || navigating) && Self::is_holding_bow(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(hard_attack_interval) = self.skeleton_hard_interval
            && (self.equipment.is_none() || self.equipment_changed(mob))
        {
            self.reassess(mob, hard_attack_interval);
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
        let Some(target) = mob.get_mob_entity().get_target() else {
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

        {
            let steered = mob.get_mob_entity().steered();
            let mut navigator = steered.navigator();
            if distance_sq <= self.squared_range && self.see_time >= 20 {
                navigator.stop();
                self.strafing_time += 1;
            } else {
                if let Some(living) = target.get_living_entity() {
                    navigator.move_to_entity(
                        living,
                        self.speed,
                        &steered.mob_entity().living_entity,
                    );
                } else {
                    navigator.set_progress(NavigatorGoal {
                        current_progress: mob_pos,
                        destination: target_pos,
                        speed: self.speed,
                    });
                }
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

        if self.is_drawing_bow(mob) {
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
                self.attack_time = self.min_attack_interval;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::entity::mob::illusioner::IllusionerEntity;
    use crate::entity::passive::cow::CowEntity;
    use crate::world::World;
    use pumpkin_data::Block;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;

    fn bow_and_target(
        world: &Arc<World>,
    ) -> (Arc<IllusionerEntity>, Arc<CowEntity>, BowAttackGoal) {
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let illusioner = IllusionerEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ILLUSIONER,
        ));
        let target = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(15.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        let mob = &illusioner.mob_entity;
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::BOW));
        mob.set_target(Some(target.clone()));
        let mut goal = BowAttackGoal::fixed_interval(0.5, 20, 15.0);
        assert!(goal.can_start(illusioner.as_ref()));
        goal.start(illusioner.as_ref());
        (illusioner, target, goal)
    }

    #[tokio::test]
    async fn illusioner_piercing_bow_hits_each_target_once_and_stops_at_its_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{Enchantment, data_component_impl::EnchantmentsImpl};
        use pumpkin_nbt::compound::NbtCompound;
        use std::borrow::Cow;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (shooter, _target, mut goal) = bow_and_target(&world);
        let mut bow = ItemStack::new(1, &Item::BOW);
        bow.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![(&Enchantment::PIERCING, 2)]),
        });
        shooter
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, bow);
        for _ in 0..21 {
            goal.tick(shooter.as_ref());
        }
        let shot = world.entities.load()[0].clone();
        let arrow = shot
            .cast_any()
            .downcast_ref::<ArrowEntity>()
            .expect("fired arrow");
        let mut saved = NbtCompound::new();
        shot.write_nbt(&mut saved);
        assert_eq!(saved.get_byte("PierceLevel"), Some(2));
        arrow.set_base_damage(0.125);
        shot.get_entity().set_pos(Vector3::new(0.5, 65.0, 0.5));
        shot.get_entity()
            .velocity
            .store(Vector3::new(5.0, 0.0, 0.0));
        let victims = [2.0, 3.3, 4.6, 7.7].map(|x| {
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(x, 64.0, 0.5),
                &EntityType::COW,
            ));
            let health = cow.get_mob_entity().living_entity.health.load();
            world.add_entity_silent(cow.clone());
            (cow, health)
        });
        shot.tick(shot.as_ref(), &server);
        assert!(shot.get_entity().is_alive());
        for (cow, health) in &victims[..3] {
            assert_eq!(
                cow.get_mob_entity().living_entity.health.load(),
                health - 1.0
            );
        }
        shot.tick(shot.as_ref(), &server);
        assert!(shot.get_entity().is_removed());
        let (last, health) = &victims[3];
        assert_eq!(last.get_mob_entity().living_entity.health.load(), *health);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn illusioner_keeps_drawing_after_equipping_armor()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let (illusioner, _target, mut goal) = bow_and_target(&world);
        let mob = &illusioner.mob_entity;
        for tick in 0..=60 {
            if tick == 10 {
                mob.set_item_slot(&EquipmentSlot::HEAD, ItemStack::new(1, &Item::IRON_HELMET));
            }
            assert!(goal.should_continue(illusioner.as_ref()));
            goal.tick(illusioner.as_ref());
            assert_eq!(
                world
                    .entities
                    .load()
                    .iter()
                    .filter(|e| e.get_entity().entity_type == &EntityType::ARROW)
                    .count(),
                usize::from(tick >= 20) + usize::from(tick >= 60),
                "wrong arrow count at tick {tick}"
            );
        }
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::EMPTY.clone());
        assert!(!goal.should_continue(illusioner.as_ref()));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn moving_the_bow_to_the_other_hand_restarts_the_draw()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let (illusioner, _target, mut goal) = bow_and_target(&world);
        let mob = illusioner.as_ref();
        for _ in 0..20 {
            goal.tick(mob);
        }
        mob.mob_entity
            .set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::new(1, &Item::BOW));
        mob.mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::EMPTY.clone());
        for _ in 0..20 {
            assert!(goal.should_continue(mob));
            goal.tick(mob);
        }
        assert!(world.entities.load().is_empty());
        goal.tick(mob);
        assert_eq!(world.entities.load().len(), 1);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn illusioner_strafes_at_fifteen_blocks_and_cancels_draw_when_hidden()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let (illusioner, target, mut goal) = bow_and_target(&world);
        let mob = illusioner.as_ref();
        for _ in 0..19 {
            goal.tick(mob);
            assert!(!mob.is_navigator_idle());
        }
        goal.tick(mob);
        assert!(mob.is_navigator_idle());
        target.get_entity().set_pos(Vector3::new(15.51, 64.0, 0.5));
        goal.tick(mob);
        assert!(!mob.is_navigator_idle());

        target.get_entity().set_pos(Vector3::new(15.5, 64.0, 0.5));
        world.set_block_state(
            &BlockPos::new(3, 65, 0),
            Block::STONE.default_state.id,
            BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        mob.mob_entity
            .sensing
            .lock()
            .map_err(|e| e.to_string())?
            .tick();
        for _ in 0..60 {
            goal.tick(mob);
        }
        assert!(BowAttackGoal::is_using_item(mob));
        goal.tick(mob);
        assert!(!BowAttackGoal::is_using_item(mob));
        assert!(!mob.is_navigator_idle());
        assert_eq!(world.entities.load().len(), 1, "shot while hidden");
        world.level.shutdown().await;
        Ok(())
    }
}
