use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::entity::EntityBase;
use crate::entity::mob::Mob;
use crate::entity::player::Player;
use crate::item::items::projectile_weapon::ProjectileWeaponItem;
use crate::item::{ItemBehaviour, ItemMetadata};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    ChargedProjectilesImpl, EnchantmentsImpl, EquipmentSlot, IntangibleProjectileImpl,
};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::xoroshiro128::Xoroshiro;
use pumpkin_util::random::{RandomImpl, get_seed};
use pumpkin_util::{GameMode, Hand};

pub struct CrossbowItem;

impl ItemMetadata for CrossbowItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::CROSSBOW.id])
    }
}

impl ItemBehaviour for CrossbowItem {
    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        _yaw: f32,
        _pitch: f32,
        hand: Hand,
    ) {
        let stack = player.inventory().get_stack_in_hand(hand);

        // Every crossbow carries a ChargedProjectiles component by default, so its mere
        // presence does not mean the crossbow is loaded. Vanilla checks the list is also
        // non-empty (CrossbowItem.java:68).
        if Self::is_charged(&stack) {
            Self::fire_projectiles(player, hand);
            return;
        }

        let has_projectiles = player.find_crossbow_projectile().is_some();
        if !has_projectiles && player.gamemode.load() != GameMode::Creative {
            return;
        }

        player
            .living_entity
            .set_active_hand(hand, stack, Self::USE_DURATION);
    }

    fn on_use_tick(
        &self,
        _stack: &ItemStack,
        user: &dyn crate::entity::EntityBase,
        remaining_use_ticks: i32,
    ) {
        let Some((hand, slot, mut stack)) = Self::read_charging_stack(user) else {
            if let Some(player) = user.get_player() {
                player.living_entity.clear_active_hand();
            }
            return;
        };
        let entity = user.get_entity();
        let world = entity.world.load_full();
        let pos = entity.pos.load();
        let use_ticks = Self::USE_DURATION - remaining_use_ticks;
        Self::play_charging_progress_sounds(&world, &pos, &stack, use_ticks);

        if use_ticks >= Self::get_charge_duration(&stack)
            && !Self::is_charged(&stack)
            && Self::try_load_projectiles_for_living(user, hand, &slot, &mut stack)
        {
            Self::play_loading_end_sound(&world, &pos, user.sound_source());
        }
        if user.get_player().is_none()
            && let Some(living) = user.get_living_entity()
        {
            *living
                .item_in_use
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stack);
        }
    }

    fn on_stopped_using(&self, stack: &ItemStack, player: &Player) {
        let remaining_use_ticks = player.living_entity.item_use_time.load(Ordering::Relaxed);
        if remaining_use_ticks > 0 {
            self.on_use_tick(stack, player, remaining_use_ticks);
        }
        player.living_entity.clear_active_hand();
    }

    fn get_use_duration(&self) -> i32 {
        Self::USE_DURATION
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl CrossbowItem {
    pub const USE_DURATION: i32 = 72000;
    pub const ARROW_POWER: f32 = 3.15;
    pub const FIREWORK_POWER: f32 = 1.6;
    const HIGH_SHOT_PITCH: f32 = 0.63;
    const LOW_SHOT_PITCH: f32 = 0.43;
    pub const MOB_ARROW_POWER: f32 = 1.6;

    #[must_use]
    pub fn get_charge_duration(stack: &ItemStack) -> i32 {
        crate::enchantment::EnchantmentHelper::modify_crossbow_charge_time(stack, 25).max(1)
    }

    /// Start and middle charging sounds from vanilla `CrossbowItem.onUseTick`, played once
    /// as the charge crosses 20% and 50%.
    pub fn play_charging_progress_sounds(
        world: &crate::world::World,
        pos: &Vector3<f64>,
        stack: &ItemStack,
        use_ticks: i32,
    ) {
        let charge_time = Self::get_charge_duration(stack) as f32;
        let prev_percent = (use_ticks - 1) as f32 / charge_time;
        let tick_percent = use_ticks as f32 / charge_time;
        let quick_charge = Self::quick_charge_level(stack);

        if prev_percent < 0.2 && tick_percent >= 0.2 {
            let start_sound = match quick_charge {
                1 => Sound::ItemCrossbowQuickCharge1,
                2 => Sound::ItemCrossbowQuickCharge2,
                3.. => Sound::ItemCrossbowQuickCharge3,
                _ => Sound::ItemCrossbowLoadingStart,
            };
            world.play_sound_fine(start_sound, SoundCategory::Players, pos, 0.5, 1.0);
        }

        if prev_percent < 0.5 && tick_percent >= 0.5 && quick_charge == 0 {
            world.play_sound_fine(
                Sound::ItemCrossbowLoadingMiddle,
                SoundCategory::Players,
                pos,
                0.5,
                1.0,
            );
        }
    }

    pub fn play_loading_end_sound(
        world: &crate::world::World,
        pos: &Vector3<f64>,
        category: SoundCategory,
    ) {
        world.play_sound_fine(
            Sound::ItemCrossbowLoadingEnd,
            category,
            pos,
            1.0,
            1.0 / (rand::random::<f32>() * 0.5 + 1.0) + 0.2,
        );
    }

    const fn durability_use(projectile: &ItemStack) -> i32 {
        if projectile.item.id == Item::FIREWORK_ROCKET.id {
            3
        } else {
            1
        }
    }
    pub fn clear_charged_projectiles(stack: &mut ItemStack) {
        stack
            .patch
            .retain(|(id, _)| *id != DataComponent::ChargedProjectiles);
    }

    fn load_projectiles_into_stack(
        stack: &mut ItemStack,
        projectile: &ItemStack,
        is_creative: bool,
    ) -> Option<bool> {
        let drawn = ProjectileWeaponItem::draw(stack, projectile, is_creative);
        let used_ammo = drawn
            .first()?
            .get_data_component::<IntangibleProjectileImpl>()
            .is_none();
        let charged_nbts: Vec<_> = drawn.iter().filter_map(ItemStack::to_nbt).collect();
        Self::clear_charged_projectiles(stack);
        stack.patch.push((
            DataComponent::ChargedProjectiles,
            Some(Box::new(ChargedProjectilesImpl {
                projectiles: charged_nbts,
            })),
        ));
        Some(used_ammo)
    }

    /// Loads default mob ammo (arrows, scaled by Multishot) into `stack`.
    pub fn load_mob_default_projectiles(stack: &mut ItemStack) -> bool {
        Self::load_projectiles_into_stack(stack, &ItemStack::new(1, &Item::ARROW), false).is_some()
    }

    #[must_use]
    pub fn read_charging_stack(
        user: &dyn crate::entity::EntityBase,
    ) -> Option<(Hand, EquipmentSlot, ItemStack)> {
        let living = user.get_living_entity()?;
        let active_hand = *living
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let hand = if user.get_player().is_some() {
            active_hand.unwrap_or(Hand::Right)
        } else {
            active_hand?
        };
        let slot = if hand == Hand::Left {
            EquipmentSlot::OFF_HAND
        } else {
            EquipmentSlot::MAIN_HAND
        };
        if let Some(player) = user.get_player() {
            let stack = player.inventory().get_stack_in_hand(hand);
            return (!stack.is_empty() && stack.item.id == Item::CROSSBOW.id)
                .then_some((hand, slot, stack));
        }
        let used_id = living
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|item| !item.is_empty())
            .map(|item| item.item.id)?;
        if used_id != Item::CROSSBOW.id {
            return None;
        }
        let current = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&slot);
        (!current.is_empty() && current.item.id == Item::CROSSBOW.id)
            .then_some((hand, slot, current))
    }

    fn try_load_projectiles_for_living(
        user: &dyn crate::entity::EntityBase,
        hand: Hand,
        slot: &EquipmentSlot,
        stack: &mut ItemStack,
    ) -> bool {
        if let Some(player) = user.get_player() {
            return Self::try_load_projectiles(player, hand, stack);
        }
        let Some(mob) = user.get_mob() else {
            return false;
        };
        Self::try_load_mob_projectiles(mob, slot, stack)
    }

    fn try_load_mob_projectiles(
        mob: &dyn Mob,
        slot: &EquipmentSlot,
        out_stack: &mut ItemStack,
    ) -> bool {
        let living = &mob.get_mob_entity().living_entity;
        let loaded = {
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut current = equipment.get(slot);
            if current.is_empty()
                || current.item.id != Item::CROSSBOW.id
                || Self::is_charged(&current)
            {
                None
            } else {
                let ammo_slot = [EquipmentSlot::OFF_HAND, EquipmentSlot::MAIN_HAND]
                    .into_iter()
                    .find(|candidate| {
                        let held = equipment.get(candidate);
                        !held.is_empty() && ProjectileWeaponItem::is_arrow_or_firework(held.item)
                    });
                let projectile = ammo_slot.as_ref().map_or_else(
                    || ItemStack::new(1, &Item::ARROW),
                    |candidate| equipment.get(candidate),
                );
                Self::load_projectiles_into_stack(&mut current, &projectile, false).map(
                    |used_ammo| {
                        equipment.put(slot, current.clone());
                        let mut updates = vec![(slot.clone(), current.clone())];
                        if let Some(ammo_slot) = ammo_slot.filter(|_| used_ammo) {
                            let mut remaining = equipment.get(&ammo_slot);
                            if remaining.item_count > 1 {
                                remaining.item_count -= 1;
                            } else {
                                remaining = ItemStack::EMPTY.clone();
                            }
                            equipment.put(&ammo_slot, remaining.clone());
                            updates.push((ammo_slot, remaining));
                        }
                        (current, updates)
                    },
                )
            }
        };
        let Some((stack, updates)) = loaded else {
            return false;
        };
        living.send_equipment_changes(&updates);
        *out_stack = stack;
        true
    }

    /// Mirrors vanilla `LivingEntity.releaseUsingItem` completion for crossbow mobs.
    pub fn release_using_mob(user: &dyn crate::entity::EntityBase) {
        let Some(living) = user.get_living_entity() else {
            return;
        };
        let remaining_use_ticks = living.item_use_time.load(Ordering::Relaxed);
        if remaining_use_ticks > 0
            && let Some((hand, slot, mut stack)) = Self::read_charging_stack(user)
        {
            let use_ticks = Self::USE_DURATION - remaining_use_ticks;
            let entity = user.get_entity();
            let world = entity.world.load_full();
            let pos = entity.pos.load();
            Self::play_charging_progress_sounds(&world, &pos, &stack, use_ticks);
            if use_ticks >= Self::get_charge_duration(&stack)
                && !Self::is_charged(&stack)
                && Self::try_load_projectiles_for_living(user, hand, &slot, &mut stack)
            {
                Self::play_loading_end_sound(&world, &pos, user.sound_source());
            }
        }
        living.clear_active_hand();
    }

    fn read_mob_crossbow_ammo(
        living: &crate::entity::living::LivingEntity,
    ) -> Option<(EquipmentSlot, ItemStack, Vec<ItemStack>)> {
        let equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = if equipment.get(&EquipmentSlot::MAIN_HAND).item.id == Item::CROSSBOW.id {
            EquipmentSlot::MAIN_HAND
        } else if equipment.get(&EquipmentSlot::OFF_HAND).item.id == Item::CROSSBOW.id {
            EquipmentSlot::OFF_HAND
        } else {
            return None;
        };
        let stack = equipment.get(&slot);
        if stack.is_empty() {
            return None;
        }
        let charged_projectiles: Vec<ItemStack> = stack
            .get_data_component::<ChargedProjectilesImpl>()
            .map(|c| {
                c.projectiles
                    .iter()
                    .filter_map(ItemStack::read_item_stack)
                    .collect()
            })
            .filter(|list: &Vec<ItemStack>| !list.is_empty())?;
        Some((slot, stack, charged_projectiles))
    }

    fn clear_charged_projectiles_if_unchanged(
        living: &crate::entity::living::LivingEntity,
        slot: &EquipmentSlot,
        weapon: &mut ItemStack,
    ) -> bool {
        if weapon
            .get_data_component::<ChargedProjectilesImpl>()
            .is_none()
        {
            return true;
        }
        let cleared = {
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current = equipment.get(slot);
            if current.is_empty() || !current.are_items_and_components_equal(weapon) {
                false
            } else {
                Self::clear_charged_projectiles(weapon);
                equipment.put(slot, weapon.clone());
                true
            }
        };
        if cleared {
            living.send_equipment_changes(&[(slot.clone(), weapon.clone())]);
        }
        cleared
    }

    fn fire_mob_crossbow_shoot_event(world: &Arc<crate::world::World>, entity_id: i32) -> bool {
        let Some(server) = world.server.upgrade() else {
            return true;
        };
        let mut event =
            crate::plugin::api::events::entity::entity_shoot_bow::EntityShootBowEvent::new(
                entity_id,
                "minecraft:crossbow".to_string(),
                1.0,
            );
        event = server.plugin_manager.fire_blocking(&server, event);
        !event.cancelled
    }

    fn shot_sound_pitch(index: usize) -> f32 {
        if index == 0 {
            return 1.0;
        }
        let base = if index & 1 == 1 {
            Self::HIGH_SHOT_PITCH
        } else {
            Self::LOW_SHOT_PITCH
        };
        1.0 / (Xoroshiro::from_seed(get_seed()).next_f32() * 0.5 + 1.8) + base
    }

    /// Fires a mob's crossbow toward `target`, matching vanilla `CrossbowItem.performShooting`
    /// and `CrossbowAttackMob.performCrossbowAttack`.
    pub fn perform_mob_crossbow_attack(mob: &dyn Mob, target: &dyn EntityBase, power: f32) {
        let mob_entity = mob.get_mob_entity();
        let living = &mob_entity.living_entity;
        let entity = &living.entity;
        let world = entity.world.load_full();
        let mob_pos = entity.pos.load();

        let Some((slot, mut weapon, charged_projectiles)) = Self::read_mob_crossbow_ammo(living)
        else {
            return;
        };
        if !Self::fire_mob_crossbow_shoot_event(&world, entity.entity_id) {
            return;
        }

        if !Self::clear_charged_projectiles_if_unchanged(living, &slot, &mut weapon) {
            return;
        }

        let target_entity = target.get_entity();
        let difficulty = world.level_info.load().difficulty as i32;
        let uncertainty = f64::from(14 - difficulty * 4);

        let max_angle =
            crate::enchantment::EnchantmentHelper::process_projectile_spread(&weapon, 0.0);
        let angle_step = if charged_projectiles.len() <= 1 {
            0.0
        } else {
            2.0 * max_angle / (charged_projectiles.len() as f32 - 1.0)
        };
        let angle_offset =
            ((charged_projectiles.len().saturating_sub(1)) % 2) as f32 * angle_step / 2.0;
        let mut direction = 1.0f32;
        let mut expected_weapon = weapon.clone();

        for (i, projectile) in charged_projectiles.iter().enumerate() {
            if projectile.is_empty() {
                continue;
            }
            let angle = angle_offset + direction * (i.div_ceil(2) as f32) * angle_step;
            direction = -direction;

            let spawned = Self::create_mob_crossbow_projectile(
                &world,
                entity,
                target_entity,
                &weapon,
                projectile,
                angle,
                power,
                uncertainty,
            );
            world.play_sound_fine(
                Sound::ItemCrossbowShoot,
                mob.sound_source(),
                &mob_pos,
                1.0,
                Self::shot_sound_pitch(i),
            );
            if !world.spawn_entity(spawned) {
                if !living.damage_equipped_item_matching(&world, &slot, &mut expected_weapon, 0) {
                    break;
                }
                continue;
            }

            // Vanilla `ProjectileWeaponItem.shoot`: apply durability after each spawned projectile
            // only if the expected crossbow is still equipped, and abort on swap or break.
            let durability_use = Self::durability_use(projectile);
            if !living.damage_equipped_item_matching(
                &world,
                &slot,
                &mut expected_weapon,
                durability_use,
            ) {
                break;
            }
        }

        if let Some(crossbow_mob) = mob.as_crossbow_attack_mob() {
            crossbow_mob.on_crossbow_attack_performed();
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn create_mob_crossbow_projectile(
        world: &Arc<crate::world::World>,
        shooter: &crate::entity::Entity,
        target: &crate::entity::Entity,
        weapon: &ItemStack,
        projectile: &ItemStack,
        angle: f32,
        power: f32,
        uncertainty: f64,
    ) -> Arc<dyn EntityBase> {
        let mob_pos = shooter.pos.load();
        let target_pos = target.pos.load();
        let dx = target_pos.x - mob_pos.x;
        let dz = target_pos.z - mob_pos.z;
        let horizontal_distance = dx.hypot(dz);
        let target_y = target_pos.y + f64::from(target.entity_dimension.load().height) / 3.0;

        if projectile.item.id == Item::FIREWORK_ROCKET.id {
            let spawn_y = shooter.get_eye_y() - 0.15;
            let rocket_entity = crate::entity::Entity::new(
                world.clone(),
                Vector3::new(mob_pos.x, spawn_y, mob_pos.z),
                &pumpkin_data::entity::EntityType::FIREWORK_ROCKET,
            );
            let rocket =
                crate::entity::projectile::firework_rocket::FireworkRocketEntity::new_shot_at_angle(
                    rocket_entity,
                    shooter,
                    projectile.copy_with_count(1),
                );
            let dy = target_y - spawn_y + horizontal_distance * 0.2;
            let shot = Self::shot_vector_with_angle(Vector3::new(dx, dy, dz), angle);
            rocket
                .entity
                .set_velocity(shot.x, shot.y, shot.z, f64::from(power), uncertainty);
            Arc::new(rocket)
        } else {
            let arrow = ProjectileWeaponItem::create_projectile(
                world.clone(),
                shooter,
                weapon,
                projectile,
                false,
                false,
            );
            // Mob-shot arrows are non-collectible by survival players (vanilla `Pickup.DISALLOWED`).
            if arrow.pickup.load() == crate::entity::projectile::arrow::ArrowPickup::Allowed {
                arrow
                    .pickup
                    .store(crate::entity::projectile::arrow::ArrowPickup::Disallowed);
            }
            let dy = target_y - arrow.entity.pos.load().y + horizontal_distance * 0.2;
            let shot = Self::shot_vector_with_angle(Vector3::new(dx, dy, dz), angle);
            arrow.set_velocity(shot.x, shot.y, shot.z, f64::from(power), uncertainty);
            Arc::new(arrow)
        }
    }

    fn shot_vector_with_angle(original: Vector3<f64>, angle_degrees: f32) -> Vector3<f64> {
        let view = original.normalize();
        if angle_degrees == 0.0 {
            return view;
        }
        let mut perp = view.cross(&Vector3::new(0.0, 1.0, 0.0));
        if perp.length_squared() <= 1.0e-7 {
            perp = view.cross(&Vector3::new(1.0, 0.0, 0.0));
        }
        perp = perp.normalize();
        let rot_axis = Self::rotate_around_axis(view, perp, std::f64::consts::FRAC_PI_2);
        Self::rotate_around_axis(view, rot_axis, f64::from(angle_degrees).to_radians())
    }

    fn rotate_around_axis(v: Vector3<f64>, axis: Vector3<f64>, radians: f64) -> Vector3<f64> {
        let axis = axis.normalize();
        let (sin, cos) = radians.sin_cos();
        let dot = axis.dot(&v);
        let cross = axis.cross(&v);
        Vector3::new(
            v.x * cos + cross.x * sin + axis.x * dot * (1.0 - cos),
            v.y * cos + cross.y * sin + axis.y * dot * (1.0 - cos),
            v.z * cos + cross.z * sin + axis.z * dot * (1.0 - cos),
        )
    }

    #[must_use]
    pub fn is_charged(stack: &ItemStack) -> bool {
        stack
            .get_data_component::<ChargedProjectilesImpl>()
            .is_some_and(|charged| !charged.projectiles.is_empty())
    }

    fn quick_charge_level(stack: &ItemStack) -> i32 {
        stack
            .get_data_component::<EnchantmentsImpl>()
            .and_then(|enchantments| {
                enchantments
                    .enchantment
                    .iter()
                    .find(|(e, _)| **e == pumpkin_data::Enchantment::QUICK_CHARGE)
                    .map(|(_, level)| *level)
            })
            .unwrap_or(0)
    }

    fn try_load_projectiles(player: &Player, hand: Hand, stack: &mut ItemStack) -> bool {
        let arrow_slot = player.find_crossbow_projectile();
        let is_creative = player.gamemode.load() == GameMode::Creative;
        let projectile = match arrow_slot {
            Some(slot) => player.inventory().get_slot(slot),
            None if is_creative => ItemStack::new(1, &Item::ARROW),
            None => return false,
        };

        let Some(used_ammo) = Self::load_projectiles_into_stack(stack, &projectile, is_creative)
        else {
            return false;
        };
        player.inventory().set_stack_in_hand(hand, stack.clone());

        if let Some(slot) = arrow_slot
            && used_ammo
        {
            player.consume_arrow(slot);
        }

        true
    }

    fn fire_projectiles(player: &Player, hand: Hand) {
        let mut held = player.inventory().get_stack_in_hand(hand);
        let projectiles: Vec<ItemStack> = match held.get_data_component::<ChargedProjectilesImpl>()
        {
            Some(charged) if !charged.projectiles.is_empty() => charged
                .projectiles
                .iter()
                .filter_map(ItemStack::read_item_stack)
                .collect(),
            _ => return,
        };
        Self::clear_charged_projectiles(&mut held);
        player.inventory().set_stack_in_hand(hand, held.clone());
        if projectiles.is_empty() {
            return;
        }

        let power = if projectiles
            .iter()
            .any(|p| p.item.id == Item::FIREWORK_ROCKET.id)
        {
            Self::FIREWORK_POWER
        } else {
            Self::ARROW_POWER
        };
        Self::shoot(player, hand, &held, &projectiles, power);

        let weapon_item = if player.inventory().get_stack_in_hand(hand).is_empty() {
            &Item::AIR
        } else {
            held.item
        };
        player.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::ShotCrossbow {
                item_id: weapon_item.registry_key.to_string(),
            },
        );
        player.increment_stat(StatisticCategory::Used, i32::from(weapon_item.id), 1);
    }

    fn shoot(
        player: &Player,
        hand: Hand,
        weapon: &ItemStack,
        projectiles: &[ItemStack],
        power: f32,
    ) {
        let world = player.world();
        let shooter = player.get_entity();
        let slot = if hand == Hand::Left {
            EquipmentSlot::OFF_HAND
        } else {
            EquipmentSlot::MAIN_HAND
        };

        let max_angle =
            crate::enchantment::EnchantmentHelper::process_projectile_spread(weapon, 0.0);
        let angle_step = if projectiles.len() == 1 {
            0.0
        } else {
            2.0 * max_angle / (projectiles.len() as f32 - 1.0)
        };
        let angle_offset = ((projectiles.len() - 1) % 2) as f32 * angle_step / 2.0;
        let mut direction = 1.0f32;
        let mut expected_weapon = weapon.clone();

        let (yaw, pitch) = (
            f64::from(shooter.yaw.load()),
            f64::from(shooter.pitch.load()),
        );
        let view = Vector3::<f64>::rotation_vector(pitch, yaw);
        let up = Vector3::<f64>::rotation_vector(pitch - 90.0, yaw);

        for (i, projectile) in projectiles.iter().enumerate() {
            if projectile.is_empty() {
                continue;
            }
            let angle = angle_offset + direction * (i.div_ceil(2) as f32) * angle_step;
            direction = -direction;
            let shot = Self::rotate_around_axis(view, up, f64::from(angle).to_radians());

            let spawned: Arc<dyn EntityBase> = if projectile.item.id == Item::FIREWORK_ROCKET.id {
                let pos = shooter.pos.load();
                let rocket_entity = crate::entity::Entity::new(
                    world.clone(),
                    Vector3::new(pos.x, shooter.get_eye_y() - 0.15, pos.z),
                    &pumpkin_data::entity::EntityType::FIREWORK_ROCKET,
                );
                let rocket =
                    crate::entity::projectile::firework_rocket::FireworkRocketEntity::new_shot_at_angle(
                        rocket_entity,
                        shooter,
                        projectile.copy_with_count(1),
                    );
                rocket
                    .entity
                    .set_velocity(shot.x, shot.y, shot.z, f64::from(power), 1.0);
                Arc::new(rocket)
            } else {
                let arrow = ProjectileWeaponItem::create_projectile(
                    world.clone(),
                    shooter,
                    weapon,
                    projectile,
                    true,
                    false,
                );
                arrow.set_velocity(shot.x, shot.y, shot.z, f64::from(power), 1.0);
                Arc::new(arrow)
            };
            world.play_sound_fine(
                Sound::ItemCrossbowShoot,
                player.sound_source(),
                &shooter.pos.load(),
                1.0,
                Self::shot_sound_pitch(i),
            );
            if !world.spawn_entity(spawned) {
                continue;
            }
            let Some(slot_index) = player.inventory().equipment_slot_index(&slot) else {
                break;
            };
            let current = player.inventory().get_slot(slot_index);
            if current.is_empty() || !current.are_items_and_components_equal(&expected_weapon) {
                continue;
            }

            player.damage_item_in_slot(&slot, Self::durability_use(projectile));
            let current = player.inventory().get_slot(slot_index);
            if current.is_empty() {
                break;
            }
            if crate::entity::living::same_ignoring_damage(&current, &expected_weapon) {
                expected_weapon = current;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::test_support::world_in_dimension;
    use crate::entity::mob::piglin::PiglinEntity;
    use crate::entity::passive::cow::CowEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn mob_crossbow_attack_damages_slot_per_projectile_and_aborts_on_break() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let shooter = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        let target = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(5.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        world.spawn_entity(shooter.clone());
        world.spawn_entity(target.clone());

        let arrow_nbt = ItemStack::new(1, &Item::ARROW)
            .to_nbt()
            .ok_or("Expected arrow NBT")?;
        let mut crossbow = ItemStack::new(1, &Item::CROSSBOW);
        let max_damage = crossbow.get_max_damage().ok_or("Crossbow max damage")?;
        crossbow.set_damage(max_damage - 2);
        crossbow.patch.push((
            DataComponent::ChargedProjectiles,
            Some(Box::new(ChargedProjectilesImpl {
                projectiles: vec![arrow_nbt.clone(), arrow_nbt.clone(), arrow_nbt],
            })),
        ));
        shooter
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, crossbow);

        CrossbowItem::perform_mob_crossbow_attack(shooter.as_ref(), target.as_ref(), 1.6);

        let spawned_arrows: Vec<_> = world
            .entities
            .load()
            .iter()
            .filter(|e| e.get_entity().entity_type == &EntityType::ARROW)
            .cloned()
            .collect();
        assert_eq!(spawned_arrows.len(), 2);
        for spawned in &spawned_arrows {
            let arrow = spawned
                .cast_any()
                .downcast_ref::<crate::entity::projectile::arrow::ArrowEntity>()
                .ok_or("Expected ArrowEntity")?;
            assert_eq!(
                arrow.pickup.load(),
                crate::entity::projectile::arrow::ArrowPickup::Disallowed
            );
        }
        assert!(shooter.main_hand_item().is_empty());

        let firework_nbt = ItemStack::new(1, &Item::FIREWORK_ROCKET)
            .to_nbt()
            .ok_or("Expected firework NBT")?;
        let mut firework_crossbow = ItemStack::new(1, &Item::CROSSBOW);
        firework_crossbow.set_damage(max_damage - 5);
        firework_crossbow.patch.push((
            DataComponent::ChargedProjectiles,
            Some(Box::new(ChargedProjectilesImpl {
                projectiles: vec![firework_nbt.clone()],
            })),
        ));
        shooter
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, firework_crossbow);

        CrossbowItem::perform_mob_crossbow_attack(shooter.as_ref(), target.as_ref(), 1.6);
        assert_eq!(shooter.main_hand_item().get_damage(), max_damage - 2);

        let mut loaded_again = shooter.main_hand_item();
        loaded_again.patch.push((
            DataComponent::ChargedProjectiles,
            Some(Box::new(ChargedProjectilesImpl {
                projectiles: vec![firework_nbt],
            })),
        ));
        shooter
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, loaded_again);
        CrossbowItem::perform_mob_crossbow_attack(shooter.as_ref(), target.as_ref(), 1.6);
        assert!(shooter.main_hand_item().is_empty());

        world.level.shutdown().await;
        Ok(())
    }

    struct SpawnHook {
        mode: Arc<std::sync::atomic::AtomicU8>,
        shooter: Arc<PiglinEntity>,
    }

    impl
        crate::plugin::EventRwHandler<
            crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
        > for SpawnHook
    {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<crate::server::Server>,
            event: &'a mut crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
        ) -> crate::plugin::BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type != EntityType::ARROW.id.to_string() {
                    return;
                }
                match self.mode.load(std::sync::atomic::Ordering::Relaxed) {
                    1 => event.cancelled = true,
                    2 => {
                        self.shooter.mob_entity.set_item_slot(
                            &EquipmentSlot::MAIN_HAND,
                            ItemStack::new(1, &Item::GOLDEN_SWORD),
                        );
                    }
                    _ => {}
                }
            })
        }
    }

    fn arrow_count(world: &Arc<crate::world::World>) -> usize {
        world
            .entities
            .load()
            .iter()
            .filter(|e| e.get_entity().entity_type == &EntityType::ARROW)
            .count()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mob_crossbow_attack_skips_wear_on_cancelled_spawn_and_aborts_on_weapon_swap()
    -> TestResult {
        use std::sync::atomic::{AtomicU8, Ordering};

        use crate::entity::ai::test_support::server;
        use crate::plugin::api::events::EventPriority;

        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::THE_NETHER);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let shooter = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        let target = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(5.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        assert!(world.spawn_entity(shooter.clone()));
        assert!(world.spawn_entity(target.clone()));

        let mode = Arc::new(AtomicU8::new(1));
        srv.plugin_manager.register_blocking(
            Arc::new(SpawnHook {
                mode: Arc::clone(&mode),
                shooter: Arc::clone(&shooter),
            }),
            EventPriority::Highest,
            None,
        );

        let arrow_nbt = ItemStack::new(1, &Item::ARROW)
            .to_nbt()
            .ok_or("Expected arrow NBT")?;
        let mut crossbow = ItemStack::new(1, &Item::CROSSBOW);
        crossbow.patch.push((
            DataComponent::ChargedProjectiles,
            Some(Box::new(ChargedProjectilesImpl {
                projectiles: vec![arrow_nbt.clone(), arrow_nbt],
            })),
        ));
        shooter
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, crossbow.clone());

        CrossbowItem::perform_mob_crossbow_attack(shooter.as_ref(), target.as_ref(), 1.6);
        assert_eq!(shooter.main_hand_item().get_damage(), 0);
        assert_eq!(arrow_count(&world), 0);

        mode.store(2, Ordering::Relaxed);
        shooter
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, crossbow);
        CrossbowItem::perform_mob_crossbow_attack(shooter.as_ref(), target.as_ref(), 1.6);
        assert_eq!(shooter.main_hand_item().item.id, Item::GOLDEN_SWORD.id);
        assert_eq!(shooter.main_hand_item().get_damage(), 0);
        assert_eq!(arrow_count(&world), 1);

        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pillager_goal_shares_crossbow_on_use_tick_charging() -> TestResult {
        use std::borrow::Cow;

        use pumpkin_data::Enchantment;
        use pumpkin_data::data_component_impl::EnchantmentsImpl;

        use crate::entity::ai::test_support::server;
        use crate::entity::mob::pillager::PillagerEntity;

        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let pillager = PillagerEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PILLAGER,
        ));
        let target: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(3.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        assert!(world.spawn_entity(pillager.clone()));
        assert!(world.spawn_entity(target.clone()));

        let mut crossbow = ItemStack::new(1, &Item::CROSSBOW);
        crossbow.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![
                (&Enchantment::QUICK_CHARGE, 2),
                (&Enchantment::MULTISHOT, 1),
            ]),
        });
        pillager
            .mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, crossbow);
        pillager.mob_entity.set_target(Some(target));

        for _ in 0..25 {
            pillager.tick(pillager.as_ref(), &srv);
            let held = pillager
                .mob_entity
                .living_entity
                .held_item(pillager.as_ref());
            if CrossbowItem::is_charged(&held) {
                break;
            }
        }

        let charged_held = pillager
            .mob_entity
            .living_entity
            .held_item(pillager.as_ref());
        let charged = charged_held
            .get_data_component::<ChargedProjectilesImpl>()
            .ok_or("Expected Pillager crossbow to charge through shared on_use_tick")?;
        assert_eq!(charged.projectiles.len(), 3);

        srv.shutdown().await;
        Ok(())
    }
}
