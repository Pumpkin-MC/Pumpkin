use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::enchantment::effects::{DamageEntity, EnchantmentEntityEffectExt};
use crate::entity::attributes::{Modifier, attribute_modifier_slot_matches};
use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::entity::projectile::arrow::ArrowEntity;
use crate::entity::{Entity, EntityBase};
use crate::plugin::api::events::entity::{AttributeCause, AttributeItemCause};
use crate::world::World;
use crate::world::loot::LootContextParameters;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::{EnchantmentsImpl, EquipmentSlot, Operation};
use pumpkin_data::enchantment::{
    Enchantment, EnchantmentEntityEffect, EnchantmentTarget, LevelBasedValue,
};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Tag, Taggable};
use pumpkin_inventory::Inventory;
use pumpkin_util::loot_table::LootCondition;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{RandomGenerator, get_seed, xoroshiro128::Xoroshiro};

pub type ActiveLocationEffectKey = (EquipmentSlot, u8, usize);

/// A location effect that runs, or that ended while a plugin kept its modifier.
#[derive(Clone)]
pub struct ActiveLocationEffect {
    enchantment: &'static Enchantment,
    /// Tells this activation from a later one of the same effect.
    activation: u64,
    /// `false` once ended: only the kept modifier is still to be taken off.
    active: bool,
    /// What plugins decided about its modifiers.
    modifiers: Vec<LocationModifier>,
}

/// A modifier a location effect asked for.
#[derive(Clone)]
struct LocationModifier {
    attribute: u8,
    requested: Modifier,
    /// Of the modifier set for it, `None` when a plugin cancelled it.
    revision: Option<u64>,
}

/// An effect that just became active, vanilla `becameActive`.
struct LocationActivation<'a> {
    key: &'a ActiveLocationEffectKey,
    id: u64,
    /// The decisions before a restart, which the same requests keep.
    previous: Vec<LocationModifier>,
}

static NEXT_LOCATION_ACTIVATION: AtomicU64 = AtomicU64::new(0);

/// Data-driven helper for enchantment effects matching vanilla `EnchantmentHelper`.
pub struct EnchantmentHelper;

impl EnchantmentHelper {
    /// Returns the highest level on equipment slots allowed by the enchantment.
    #[must_use]
    pub fn get_enchantment_level(
        enchantment: &'static Enchantment,
        caller: &dyn crate::entity::EntityBase,
    ) -> i32 {
        use pumpkin_data::data_component_impl::EquipmentSlot;
        use pumpkin_inventory::Inventory;
        let Some(living) = caller.get_living_entity() else {
            return 0;
        };
        let level = |slot: &EquipmentSlot, stack: &ItemStack| {
            if !stack.is_empty()
                && enchantment
                    .slots
                    .iter()
                    .any(|group| attribute_modifier_slot_matches(group, slot))
            {
                stack.get_enchantment_level(enchantment)
            } else {
                0
            }
        };
        caller.get_player().map_or_else(
            || {
                living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .equipment
                    .iter()
                    .map(|(slot, stack)| level(slot, stack))
                    .max()
                    .unwrap_or(0)
            },
            |player| {
                let main_hand = level(&EquipmentSlot::MAIN_HAND, &living.held_item(caller));
                player
                    .inventory
                    .equipment_slots
                    .iter()
                    .map(|(index, slot)| level(slot, &player.inventory.get_stack(*index)))
                    .max()
                    .unwrap_or(0)
                    .max(main_hand)
            },
        )
    }

    /// Iterates through enchantments on an item stack, matching vanilla `runIterationOnItem`.
    pub fn run_iteration_on_item<F>(item_stack: &ItemStack, mut visitor: F)
    where
        F: FnMut(&'static Enchantment, i32),
    {
        if let Some(enchantments) = item_stack.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                visitor(enchantment, *level);
            }
        }
    }

    /// Whether any enchantment on the item is in `tag`.
    #[must_use]
    pub fn has_tag(item_stack: &ItemStack, tag: &'static Tag) -> bool {
        let mut found = false;
        Self::run_iteration_on_item(item_stack, |enchantment, _| {
            found |= enchantment.has_tag(tag);
        });
        found
    }

    /// Applies projectile-spawned enchantment effects (e.g. Flame ignites the projectile for 100s).
    pub fn on_projectile_spawned(
        weapon: &ItemStack,
        projectile_entity: &Entity,
        arrow: Option<&ArrowEntity>,
    ) {
        let world = projectile_entity.world.load_full();
        Self::run_iteration_on_item(weapon, |enchantment, level| {
            for conditional_effect in enchantment.effects.projectile_spawned {
                conditional_effect.effect.apply(
                    &world,
                    level,
                    None,
                    Some(projectile_entity),
                    projectile_entity.pos.load(),
                );
                if let EnchantmentEntityEffect::Ignite { .. } = &conditional_effect.effect
                    && let Some(arrow) = arrow
                {
                    arrow.set_flame(true);
                }
            }
        });
    }

    /// Applies the post-attack enchantment effects of the victim's equipment and the attacker's
    /// weapon, mirroring vanilla `doPostAttackEffectsWithItemSource`.
    pub fn on_post_attack(
        attacker: &dyn EntityBase,
        victim: &dyn EntityBase,
        weapon: &ItemStack,
        damage_type: DamageType,
    ) {
        let world = victim.get_entity().world.load_full();
        Self::apply_post_attack_effects(
            &world,
            victim,
            Some(weapon),
            Some(attacker),
            Some(attacker),
            damage_type,
        );
    }

    pub fn do_post_attack_effects(
        victim: &dyn EntityBase,
        attacker: Option<&dyn EntityBase>,
        direct_entity: Option<&dyn EntityBase>,
        damage_type: DamageType,
    ) {
        let weapon = attacker.and_then(|attacker| {
            attacker
                .get_living_entity()
                .map(|living| living.weapon_item(attacker))
        });
        Self::on_post_attack_with_item_source(
            victim,
            weapon.as_ref(),
            attacker,
            direct_entity,
            damage_type,
        );
    }

    pub fn on_post_attack_with_item_source(
        victim: &dyn EntityBase,
        weapon: Option<&ItemStack>,
        attacker: Option<&dyn EntityBase>,
        direct_entity: Option<&dyn EntityBase>,
        damage_type: DamageType,
    ) {
        let world = victim.get_entity().world.load_full();
        let weapon = weapon
            .filter(|_| attacker.is_some_and(|attacker| attacker.get_living_entity().is_some()));
        Self::apply_post_attack_effects(
            &world,
            victim,
            weapon,
            attacker,
            direct_entity,
            damage_type,
        );
    }

    pub(crate) fn equipped_stacks(
        living: &LivingEntity,
        player: Option<&Player>,
    ) -> Vec<(EquipmentSlot, ItemStack)> {
        let mut stacks = Vec::new();
        Self::visit_equipped_stacks(living, player, |slot, stack| {
            stacks.push((slot.clone(), stack.clone()));
        });
        stacks
    }

    pub(crate) fn visit_equipped_stacks(
        living: &LivingEntity,
        player: Option<&Player>,
        mut visit: impl FnMut(&EquipmentSlot, &ItemStack),
    ) {
        if let Some(player) = player {
            let main = player
                .inventory
                .main_inventory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            visit(
                &EquipmentSlot::MAIN_HAND,
                &main[player.inventory.get_selected_slot() as usize],
            );
        }
        let equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match player {
            Some(player) => {
                for slot in player.inventory.equipment_slots.values() {
                    visit(
                        slot,
                        equipment.equipment.get(slot).unwrap_or(ItemStack::EMPTY),
                    );
                }
            }
            None => {
                for (slot, stack) in &equipment.equipment {
                    visit(slot, stack);
                }
            }
        }
    }

    fn requirements_match(
        requirements: Option<LootCondition>,
        params: &LootContextParameters<'_>,
        level: i32,
    ) -> bool {
        requirements.is_none_or(|requirements| {
            let params = LootContextParameters {
                enchantment_level: Some(level),
                ..params.clone()
            };
            crate::world::loot::test_loot_condition(requirements, &params)
        })
    }

    fn post_attack_target<'a>(
        affected: Option<EnchantmentTarget>,
        victim: &'a dyn EntityBase,
        attacker: Option<&'a dyn EntityBase>,
        direct_entity: Option<&'a dyn EntityBase>,
    ) -> Option<&'a Entity> {
        match affected? {
            EnchantmentTarget::Attacker => attacker.map(EntityBase::get_entity),
            EnchantmentTarget::DamagingEntity => direct_entity.map(EntityBase::get_entity),
            EnchantmentTarget::Victim => Some(victim.get_entity()),
        }
    }

    fn apply_post_attack_effect(
        world: &Arc<World>,
        level: i32,
        effect: &EnchantmentEntityEffect,
        owner: Option<&Arc<Player>>,
        target: &Entity,
        holder: &dyn EntityBase,
        slot: &EquipmentSlot,
    ) {
        match effect {
            EnchantmentEntityEffect::AllOf(effects) => {
                for effect in *effects {
                    Self::apply_post_attack_effect(
                        world, level, effect, owner, target, holder, slot,
                    );
                }
            }
            EnchantmentEntityEffect::ChangeItemDamage { amount } => {
                if let Some(living) = holder.get_living_entity() {
                    living.damage_equipped_item(world, slot, amount.calculate(level) as i32);
                }
            }
            EnchantmentEntityEffect::DamageEntity {
                min_damage,
                max_damage,
                damage_type,
            } => {
                let mut rng = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(get_seed()));
                let damage =
                    DamageEntity::new(min_damage.clone(), max_damage.clone(), *damage_type)
                        .calculate_damage(level, &mut rng);
                let damage_type = damage_type.copied().unwrap_or(DamageType::GENERIC);
                let target_entity = world
                    .get_player_by_id(target.entity_id)
                    .map(|p| p as Arc<dyn EntityBase>)
                    .or_else(|| world.get_entity_by_id(target.entity_id));
                if let Some(target_entity) = target_entity {
                    target_entity.damage_with_context(
                        target_entity.as_ref(),
                        damage,
                        damage_type,
                        None,
                        Some(holder),
                        Some(holder),
                    );
                }
            }
            _ => effect.apply(world, level, owner, Some(target), target.pos.load()),
        }
    }

    fn apply_post_attack_effects(
        world: &Arc<World>,
        victim: &dyn EntityBase,
        weapon: Option<&ItemStack>,
        attacker: Option<&dyn EntityBase>,
        direct_entity: Option<&dyn EntityBase>,
        damage_type: DamageType,
    ) {
        let victim_entity = victim.get_entity();
        let params = LootContextParameters {
            world: Some(world.as_ref()),
            this_entity: Some(victim),
            killer_entity: attacker,
            direct_killer_entity: direct_entity,
            position: Some(victim_entity.pos.load()),
            damage_type: Some(damage_type),
            ..Default::default()
        };

        if let Some(living) = victim.get_living_entity() {
            let owner = world.get_player_by_id(victim_entity.entity_id);
            for (slot, stack) in Self::equipped_stacks(living, owner.as_deref()) {
                Self::run_iteration_on_item(&stack, |enchantment, level| {
                    if !enchantment
                        .slots
                        .iter()
                        .any(|group| attribute_modifier_slot_matches(group, &slot))
                    {
                        return;
                    }
                    for targeted_effect in enchantment.get_post_attack_effects() {
                        if targeted_effect.enchanted != Some(EnchantmentTarget::Victim)
                            || !Self::requirements_match(
                                targeted_effect.requirements,
                                &params,
                                level,
                            )
                        {
                            continue;
                        }
                        if let Some(target) = Self::post_attack_target(
                            targeted_effect.affected,
                            victim,
                            attacker,
                            direct_entity,
                        ) {
                            Self::apply_post_attack_effect(
                                world,
                                level,
                                &targeted_effect.effect,
                                owner.as_ref(),
                                target,
                                victim,
                                &slot,
                            );
                        }
                    }
                });
            }
        }

        if let Some(weapon) = weapon
            && let Some(attacker) = attacker
        {
            let owner = world.get_player_by_id(attacker.get_entity().entity_id);
            Self::run_iteration_on_item(weapon, |enchantment, level| {
                if !enchantment
                    .slots
                    .iter()
                    .any(|group| attribute_modifier_slot_matches(group, &EquipmentSlot::MAIN_HAND))
                {
                    return;
                }
                for targeted_effect in enchantment.get_post_attack_effects() {
                    if targeted_effect.enchanted != Some(EnchantmentTarget::Attacker)
                        || !Self::requirements_match(targeted_effect.requirements, &params, level)
                    {
                        continue;
                    }
                    if let Some(target) = Self::post_attack_target(
                        targeted_effect.affected,
                        victim,
                        Some(attacker),
                        direct_entity,
                    ) {
                        Self::apply_post_attack_effect(
                            world,
                            level,
                            &targeted_effect.effect,
                            owner.as_ref(),
                            target,
                            attacker,
                            &EquipmentSlot::MAIN_HAND,
                        );
                    }
                }
            });
        }
    }

    /// Computes projectile spread angle using data-driven projectile spread effects.
    #[must_use]
    pub fn process_projectile_spread(weapon: &ItemStack, base_spread: f32) -> f32 {
        let mut spread = base_spread;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_projectile_spread(*level, &mut spread);
            }
        }
        spread
    }

    /// Computes projectile count using data-driven projectile count effects.
    #[must_use]
    pub fn process_projectile_count(weapon: &ItemStack, base_count: usize) -> usize {
        let mut count = base_count as f32;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_projectile_count(*level, &mut count);
            }
        }
        count as usize
    }

    /// Computes projectile piercing level using data-driven piercing effects.
    #[must_use]
    pub fn process_projectile_piercing(weapon: &ItemStack, base_piercing: u8) -> u8 {
        let mut piercing = f32::from(base_piercing);
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_piercing_count(*level, &mut piercing);
            }
        }
        piercing as u8
    }

    /// Computes ammo use using data-driven ammo use effects (e.g. Infinity).
    #[must_use]
    pub fn process_ammo_use(weapon: &ItemStack, projectile: &ItemStack, base_ammo: i32) -> i32 {
        let mut ammo = base_ammo as f32;
        if projectile.item.id == Item::ARROW.id
            && let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>()
        {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_ammo_count(*level, &mut ammo);
            }
        }
        ammo as i32
    }

    /// Modifies damage using data-driven damage effects (e.g. Power / Sharpness).
    #[must_use]
    pub fn modify_damage(weapon: &ItemStack, base_damage: f64) -> f64 {
        let mut damage = base_damage;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_damage(*level, &mut damage);
            }
        }
        damage
    }

    /// Modifies damage against a specific target type (e.g. Impaling, Smite, Bane of Arthropods, Sharpness).
    #[must_use]
    pub fn modify_damage_against(
        weapon: &ItemStack,
        base_damage: f64,
        victim_type: Option<&'static EntityType>,
    ) -> f64 {
        let mut damage = base_damage;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_damage_against(*level, &mut damage, victim_type);
            }
        }
        damage
    }

    /// Applies post-attack enchantment effects for a thrown trident hitting `victim`.
    pub fn on_trident_post_attack(
        world: &Arc<World>,
        trident: &Entity,
        owner: Option<&dyn EntityBase>,
        victim: &dyn EntityBase,
        weapon: &ItemStack,
    ) {
        let attacker = owner.unwrap_or(trident);
        Self::apply_post_attack_effects(
            world,
            victim,
            Some(weapon),
            Some(attacker),
            Some(trident),
            DamageType::TRIDENT,
        );
    }

    /// Modifies smash / fall-based damage using data-driven effects (e.g. Density).
    #[must_use]
    pub fn modify_fall_based_damage(weapon: &ItemStack, base_damage: f64) -> f64 {
        let mut damage = base_damage;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_fall_based_damage(*level, &mut damage);
            }
        }
        damage
    }

    /// Modifies knockback using data-driven knockback effects (e.g. Punch / Knockback).
    #[must_use]
    pub fn modify_knockback(weapon: &ItemStack, base_knockback: f32) -> f32 {
        let mut knockback = base_knockback;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_knockback(*level, &mut knockback);
            }
        }
        knockback
    }

    #[must_use]
    pub fn modify_melee_knockback(weapon: &ItemStack, base_knockback: f32) -> f32 {
        let mut knockback = base_knockback;
        Self::run_iteration_on_item(weapon, |enchantment, level| {
            if *enchantment != Enchantment::PUNCH {
                enchantment.modify_knockback(level, &mut knockback);
            }
        });
        knockback
    }

    /// Modifies armor effectiveness using data-driven effects (e.g. Breach).
    #[must_use]
    pub fn modify_armor_effectiveness(weapon: &ItemStack, base_effectiveness: f32) -> f32 {
        let mut effectiveness = base_effectiveness;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_armor_effectiveness(*level, &mut effectiveness);
            }
        }
        effectiveness
    }

    /// Modifies crossbow charge time using data-driven charge time effects (e.g. Quick Charge).
    #[must_use]
    pub fn modify_crossbow_charge_time(weapon: &ItemStack, base_ticks: i32) -> i32 {
        let mut charge_time = base_ticks as f32;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                let mut change_sec = 0.0f32;
                enchantment.modify_crossbow_charge_time(*level, &mut change_sec);
                charge_time += change_sec * 20.0;
            }
        }
        (charge_time as i32).max(0)
    }

    /// Modifies durability change using data-driven item damage effects (e.g. Unbreaking).
    #[must_use]
    pub fn modify_durability_change(item: &ItemStack, base_change: f32) -> f32 {
        let mut change = base_change;
        if let Some(enchantments) = item.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                for effect in enchantment.effects.item_damage {
                    change = effect.effect.process(*level, change);
                }
            }
        }
        change
    }

    /// Modifies block experience using data-driven block experience effects (e.g. Fortune).
    #[must_use]
    pub fn modify_block_experience(tool: &ItemStack, base_xp: i32) -> i32 {
        let mut xp = base_xp as f32;
        if let Some(enchantments) = tool.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_block_experience(*level, &mut xp);
            }
        }
        (xp as i32).max(0)
    }

    /// Modifies mob experience using data-driven mob experience effects (e.g. Looting).
    #[must_use]
    pub fn modify_mob_experience(weapon: &ItemStack, base_xp: i32) -> i32 {
        let mut xp = base_xp as f32;
        if let Some(enchantments) = weapon.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_mob_experience(*level, &mut xp);
            }
        }
        (xp as i32).max(0)
    }

    /// Modifies durability to repair from experience using data-driven effects (e.g. Mending).
    #[must_use]
    pub fn modify_durability_to_repair_from_xp(item: &ItemStack, base_repair: f32) -> f32 {
        let mut repair = base_repair;
        if let Some(enchantments) = item.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_durability_to_repair_from_xp(*level, &mut repair);
            }
        }
        repair
    }

    /// Modifies trident return acceleration using data-driven effects (e.g. Loyalty).
    #[must_use]
    pub fn modify_trident_return_acceleration(trident: &ItemStack, base_accel: f32) -> f32 {
        let mut accel = base_accel;
        if let Some(enchantments) = trident.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_trident_return_to_owner_acceleration(*level, &mut accel);
            }
        }
        accel
    }

    /// Modifies trident spin attack strength using data-driven effects (e.g. Riptide).
    #[must_use]
    pub fn modify_trident_spin_attack_strength(trident: &ItemStack, base_strength: f32) -> f32 {
        let mut strength = base_strength;
        if let Some(enchantments) = trident.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_trident_spin_attack_strength(*level, &mut strength);
            }
        }
        strength
    }

    /// Modifies fishing time reduction using data-driven effects (e.g. Lure).
    #[must_use]
    pub fn modify_fishing_time_reduction(rod: &ItemStack, base_reduction: f32) -> f32 {
        let mut reduction = base_reduction;
        if let Some(enchantments) = rod.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_fishing_time_reduction(*level, &mut reduction);
            }
        }
        reduction
    }

    /// Modifies fishing luck bonus using data-driven effects (e.g. Luck of the Sea).
    #[must_use]
    pub fn modify_fishing_luck_bonus(rod: &ItemStack, base_luck: f32) -> f32 {
        let mut luck = base_luck;
        if let Some(enchantments) = rod.get_data_component::<EnchantmentsImpl>() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                enchantment.modify_fishing_luck_bonus(*level, &mut luck);
            }
        }
        luck
    }

    /// Modifies damage protection across equipped armor items.
    #[must_use]
    pub fn modify_damage_protection<'a>(
        armor_items: impl IntoIterator<Item = &'a ItemStack>,
        base_protection: f32,
    ) -> f32 {
        let mut protection = base_protection;
        for item in armor_items {
            if let Some(enchantments) = item.get_data_component::<EnchantmentsImpl>() {
                for (enchantment, level) in enchantments.enchantment.iter() {
                    for effect in enchantment.effects.damage_protection {
                        protection = effect.effect.process(*level, protection);
                    }
                }
            }
        }
        protection
    }

    pub fn run_location_changed_effects(caller: &dyn EntityBase) {
        let Some(living) = caller.get_living_entity() else {
            return;
        };
        for (slot, stack) in Self::equipped_stacks(living, caller.get_player()) {
            Self::run_location_changed_effects_in_slot(caller, living, &slot, &stack);
        }
        // Asks again about modifiers a plugin kept when their item came off.
        Self::stop_unequipped_location_effects(caller, living, false);
    }

    pub fn run_location_changed_effects_in_slot(
        caller: &dyn EntityBase,
        living: &LivingEntity,
        slot: &EquipmentSlot,
        stack: &ItemStack,
    ) {
        Self::run_iteration_on_item(stack, |enchantment, level| {
            Self::run_enchantment_location_changed(caller, living, slot, enchantment, level);
        });
    }

    pub fn tick_effects(caller: &dyn EntityBase, living: &LivingEntity) {
        let mut has_tick_effects = false;
        Self::visit_equipped_stacks(living, caller.get_player(), |_, stack| {
            Self::run_iteration_on_item(stack, |enchantment, _| {
                has_tick_effects |= !enchantment.effects.tick.is_empty();
            });
        });
        if !has_tick_effects {
            return;
        }
        let entity = caller.get_entity();
        for (slot, stack) in Self::equipped_stacks(living, caller.get_player()) {
            Self::run_iteration_on_item(&stack, |enchantment, level| {
                if enchantment.effects.tick.is_empty()
                    || !enchantment
                        .slots
                        .iter()
                        .any(|modifier_slot| attribute_modifier_slot_matches(modifier_slot, &slot))
                {
                    return;
                }
                let world = entity.world.load_full();
                for conditional in enchantment.effects.tick {
                    let params = LootContextParameters {
                        world: Some(&world),
                        this_entity: Some(caller),
                        position: Some(entity.pos.load()),
                        enchantment_level: Some(level),
                        ..Default::default()
                    };
                    if Self::requirements_match(conditional.requirements, &params, level) {
                        Self::apply_location_effect(
                            &conditional.effect,
                            caller,
                            living,
                            &slot,
                            level,
                            None,
                        );
                    }
                }
            });
        }
    }

    pub fn stop_stale_location_effects(caller: &dyn EntityBase, living: &LivingEntity) {
        // A modifier a plugin kept waits for the next equipment or block change.
        Self::stop_unequipped_location_effects(caller, living, true);
    }

    /// Stops the running effects, or those a plugin kept, whose item is no longer equipped.
    fn stop_unequipped_location_effects(
        caller: &dyn EntityBase,
        living: &LivingEntity,
        running: bool,
    ) {
        let mut active_slots: Vec<EquipmentSlot> = Vec::new();
        {
            let active = living
                .active_location_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.is_empty() {
                return;
            }
            for (key, effect) in active.iter() {
                if effect.active == running && !active_slots.contains(&key.0) {
                    active_slots.push(key.0.clone());
                }
            }
        }
        for slot in active_slots {
            let stack = Self::equipped_stack(living, caller.get_player(), &slot);
            Self::stop_location_effects(living, &slot, |_, effect| {
                effect.active == running && stack.get_enchantment_level(effect.enchantment) == 0
            });
        }
    }

    fn equipped_stack(
        living: &LivingEntity,
        player: Option<&Player>,
        slot: &EquipmentSlot,
    ) -> ItemStack {
        player.map_or_else(
            || {
                living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(slot)
            },
            |player| {
                player.inventory.equipment_slot_index(slot).map_or_else(
                    || ItemStack::EMPTY.clone(),
                    |index| player.inventory.get_stack(index),
                )
            },
        )
    }

    pub fn stop_location_based_effects(living: &LivingEntity) {
        let mut slots: Vec<EquipmentSlot> = Vec::new();
        for (slot, ..) in living
            .active_location_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
        {
            if !slots.contains(slot) {
                slots.push(slot.clone());
            }
        }
        for slot in slots {
            Self::stop_location_based_effects_in_slot(living, &slot);
        }
    }

    pub fn stop_location_based_effects_in_slot(living: &LivingEntity, slot: &EquipmentSlot) {
        Self::stop_location_effects(living, slot, |_, _| true);
    }

    /// Restarts the slot's effects like vanilla does when its item changes in any way: `run`
    /// starts those whose conditions hold for an inactive effect, the others end.
    pub(crate) fn restart_location_effects_in_slot(
        living: &LivingEntity,
        slot: &EquipmentSlot,
        run: impl FnOnce(),
    ) {
        for (key, effect) in living
            .active_location_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
        {
            effect.active &= key.0 != *slot;
        }
        run();
        Self::stop_location_effects(living, slot, |_, effect| !effect.active);
    }

    fn stop_location_effects(
        living: &LivingEntity,
        slot: &EquipmentSlot,
        filter: impl Fn(&ActiveLocationEffectKey, &ActiveLocationEffect) -> bool,
    ) {
        let mut stopped = Vec::new();
        living
            .active_location_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|key, effect| {
                if key.0 == *slot && filter(key, effect) {
                    stopped.push((key.clone(), effect.clone()));
                    false
                } else {
                    true
                }
            });
        for (key, effect) in stopped {
            Self::end_location_effect(living, key, effect);
        }
    }

    /// Ends an effect already taken off the active ones. One whose modifier a plugin keeps
    /// stays tracked, so the next change can still take it off.
    fn end_location_effect(
        living: &LivingEntity,
        key: ActiveLocationEffectKey,
        effect: ActiveLocationEffect,
    ) {
        let Some(conditional) = effect.enchantment.effects.location_changed.get(key.2) else {
            return;
        };
        if !Self::deactivate_location_effect(&conditional.effect, living, &key) {
            // One a listener started again meanwhile owns the modifier now.
            living
                .active_location_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(key)
                .or_insert(ActiveLocationEffect {
                    active: false,
                    ..effect
                });
        }
    }

    fn run_enchantment_location_changed(
        caller: &dyn EntityBase,
        living: &LivingEntity,
        slot: &EquipmentSlot,
        enchantment: &'static Enchantment,
        level: i32,
    ) {
        if enchantment.effects.location_changed.is_empty() {
            return;
        }
        if !enchantment
            .slots
            .iter()
            .any(|modifier_slot| attribute_modifier_slot_matches(modifier_slot, slot))
        {
            Self::stop_location_effects(living, slot, |key, _| key.1 == enchantment.id);
            return;
        }

        let entity = caller.get_entity();
        let world = entity.world.load_full();
        let position = entity.pos.load();
        for (index, conditional) in enchantment.effects.location_changed.iter().enumerate() {
            let key = (slot.clone(), enchantment.id, index);
            let was_active = living
                .active_location_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&key)
                .is_some_and(|effect| effect.active);
            let params = LootContextParameters {
                world: Some(&world),
                this_entity: Some(caller),
                position: Some(position),
                enchantment_level: Some(level),
                enchantment_active: Some(was_active),
                ..Default::default()
            };
            if Self::requirements_match(conditional.requirements, &params, level) {
                let activation = (!was_active)
                    .then(|| Self::activate_location_effect(living, &key, enchantment));
                Self::apply_location_effect(
                    &conditional.effect,
                    caller,
                    living,
                    slot,
                    level,
                    activation.as_ref(),
                );
            } else {
                let removed = living
                    .active_location_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&key);
                if let Some(effect) = removed {
                    Self::end_location_effect(living, key, effect);
                }
            }
        }
    }

    fn activate_location_effect<'a>(
        living: &LivingEntity,
        key: &'a ActiveLocationEffectKey,
        enchantment: &'static Enchantment,
    ) -> LocationActivation<'a> {
        let id = NEXT_LOCATION_ACTIVATION.fetch_add(1, Ordering::Relaxed);
        let effect = ActiveLocationEffect {
            enchantment,
            activation: id,
            active: true,
            modifiers: Vec::new(),
        };
        let previous = living
            .active_location_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone(), effect)
            .map_or_else(Vec::new, |previous| previous.modifiers);
        LocationActivation { key, id, previous }
    }

    /// `activation` is set when the effect just became active, vanilla `becameActive`.
    fn apply_location_effect(
        effect: &EnchantmentEntityEffect,
        caller: &dyn EntityBase,
        living: &LivingEntity,
        slot: &EquipmentSlot,
        level: i32,
        activation: Option<&LocationActivation<'_>>,
    ) {
        match effect {
            EnchantmentEntityEffect::Attribute {
                id,
                attribute,
                amount,
                operation,
            } => {
                let Some(activation) = activation else {
                    return;
                };
                let modifier = Self::attribute_modifier(id, amount, operation, level, slot);
                Self::add_location_modifier(living, activation, attribute, modifier);
            }
            EnchantmentEntityEffect::ChangeItemDamage { amount } => {
                let world = caller.get_entity().world.load_full();
                living.damage_equipped_item(&world, slot, amount.calculate(level) as i32);
            }
            EnchantmentEntityEffect::AllOf(effects) => {
                for effect in *effects {
                    Self::apply_location_effect(effect, caller, living, slot, level, activation);
                }
            }
            other => {
                let entity = caller.get_entity();
                let world = entity.world.load_full();
                other.apply(&world, level, None, Some(entity), entity.pos.load());
            }
        }
    }

    /// Asks plugins about a modifier of an effect that became active and adds it.
    fn add_location_modifier(
        living: &LivingEntity,
        activation: &LocationActivation<'_>,
        attribute: &'static Attributes,
        requested: Modifier,
    ) {
        // A listener may have ended the effect while asked about an earlier modifier.
        if !living.has_attribute(attribute)
            || !Self::location_effect_runs(living, activation.key, Some(activation.id))
        {
            return;
        }
        let seen = living.modifier_revision(attribute.id, &requested.id);
        // The same request as before a restart keeps its outcome. A modifier replaced or
        // taken off since is put back like in vanilla.
        let kept = activation.previous.iter().find(|previous| {
            previous.attribute == attribute.id
                && previous.requested == requested
                && (previous.revision.is_none() || previous.revision == seen)
        });
        if let Some(kept) = kept {
            if let Some(effect) = living
                .active_location_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(activation.key)
                .filter(|effect| effect.activation == activation.id)
            {
                effect.modifiers.push(kept.clone());
            }
            return;
        }
        let cause = AttributeCause::Item(AttributeItemCause::Enchantment);
        let approved = living.approve_modifier_add(attribute, requested.clone(), cause);
        let cancelled = approved.is_none();
        // One a listener set itself meanwhile wins over the item's.
        let approved =
            approved.filter(|_| !living.modifier_set_since(attribute.id, &requested.id, seen));
        // A listener may have ended the effect meanwhile, nothing would take the modifier off
        // again. The lock keeps it from ending until the modifier is added.
        let mut active = living
            .active_location_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(effect) = active
            .get_mut(activation.key)
            .filter(|effect| effect.active && effect.activation == activation.id)
        else {
            return;
        };
        if let Some(modifier) = approved {
            living.add_approved_modifier(attribute, modifier, false);
        }
        let revision = (!cancelled)
            .then(|| living.modifier_revision(attribute.id, &requested.id))
            .flatten();
        effect.modifiers.push(LocationModifier {
            attribute: attribute.id,
            requested,
            revision,
        });
    }

    #[must_use]
    pub fn attribute_modifier(
        id: &str,
        amount: &LevelBasedValue,
        operation: &Operation,
        level: i32,
        slot: &EquipmentSlot,
    ) -> Modifier {
        Modifier {
            id: format!("{id}/{}", slot.to_name()).into(),
            amount: f64::from(amount.calculate(level)),
            operation: *operation,
        }
    }

    /// Whether the effect `key` is active, by `activation` if given.
    fn location_effect_runs(
        living: &LivingEntity,
        key: &ActiveLocationEffectKey,
        activation: Option<u64>,
    ) -> bool {
        living
            .active_location_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .is_some_and(|effect| {
                effect.active && activation.is_none_or(|id| effect.activation == id)
            })
    }

    /// `false` when a modifier stays, as a plugin kept it.
    fn deactivate_location_effect(
        effect: &EnchantmentEntityEffect,
        living: &LivingEntity,
        key: &ActiveLocationEffectKey,
    ) -> bool {
        match effect {
            EnchantmentEntityEffect::Attribute { id, attribute, .. } => {
                // A listener may have started it again while asked about an earlier modifier.
                if Self::location_effect_runs(living, key, None) {
                    return true;
                }
                let modifier_id = format!("{id}/{}", key.0.to_name());
                let cause = AttributeCause::Item(AttributeItemCause::Enchantment);
                let Some(approval) =
                    living.approve_modifier_removal(attribute, &modifier_id, cause)
                else {
                    return false;
                };
                // One a listener started again meanwhile owns the modifier now, even an
                // equal one.
                let active = living
                    .active_location_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if active.get(key).is_some_and(|effect| effect.active) {
                    return true;
                }
                living.remove_approved_modifier(attribute, &modifier_id, &approval);
                drop(active);
                living
                    .get_attribute_modifier(attribute, &modifier_id)
                    .is_none()
            }
            EnchantmentEntityEffect::AllOf(effects) => {
                let mut ended = true;
                for effect in *effects {
                    ended &= Self::deactivate_location_effect(effect, living, key);
                }
                ended
            }
            _ => true,
        }
    }

    pub fn on_post_piercing_attack(caller: &dyn EntityBase, living: &LivingEntity) {
        let slot = EquipmentSlot::MAIN_HAND;
        let stack = Self::equipped_stack(living, caller.get_player(), &slot);
        let entity = caller.get_entity();
        let world = entity.world.load_full();
        let position = entity.pos.load();
        Self::run_iteration_on_item(&stack, |enchantment, level| {
            if !enchantment
                .slots
                .iter()
                .any(|modifier_slot| attribute_modifier_slot_matches(modifier_slot, &slot))
            {
                return;
            }
            for conditional in enchantment.effects.post_piercing_attack {
                let params = LootContextParameters {
                    world: Some(&world),
                    this_entity: Some(caller),
                    position: Some(position),
                    enchantment_level: Some(level),
                    ..Default::default()
                };
                if Self::requirements_match(conditional.requirements, &params, level) {
                    Self::apply_location_effect(
                        &conditional.effect,
                        caller,
                        living,
                        &slot,
                        level,
                        None,
                    );
                }
            }
        });
    }

    /// Applies `hit_block` enchantment effects for a projectile hitting `block_pos`.
    pub fn on_hit_block(
        world: &Arc<World>,
        projectile_entity: &Entity,
        owner: Option<&Arc<Player>>,
        block_pos: &BlockPos,
        hit_pos: Vector3<f64>,
        weapon: &ItemStack,
    ) {
        const CLAMP_EPSILON: f64 = 1.0e-5f32 as f64;
        let bx = f64::from(block_pos.0.x);
        let by = f64::from(block_pos.0.y);
        let bz = f64::from(block_pos.0.z);
        let compensated_pos = Vector3::new(
            hit_pos
                .x
                .clamp(bx + CLAMP_EPSILON, bx + 1.0 - CLAMP_EPSILON),
            hit_pos
                .y
                .clamp(by + CLAMP_EPSILON, by + 1.0 - CLAMP_EPSILON),
            hit_pos
                .z
                .clamp(bz + CLAMP_EPSILON, bz + 1.0 - CLAMP_EPSILON),
        );
        let clamped_block_pos = BlockPos::floored_v(compensated_pos);

        Self::run_iteration_on_item(weapon, |enchantment, level| {
            for conditional_effect in enchantment.effects.hit_block {
                if *enchantment == Enchantment::CHANNELING {
                    // Vanilla gates channeling's `hit_block` effect on trident entity type and
                    // thunderstorm / lightning-rod / sky visibility conditions.
                    if projectile_entity.entity_type == &EntityType::TRIDENT
                        && world.is_thunderstorm()
                        && world
                            .get_block(&clamped_block_pos)
                            .has_tag(&tag::Block::MINECRAFT_LIGHTNING_RODS)
                        && world.can_see_sky(&clamped_block_pos)
                    {
                        conditional_effect.effect.apply(
                            world,
                            level,
                            owner,
                            Some(projectile_entity),
                            compensated_pos,
                        );
                    }
                } else {
                    conditional_effect.effect.apply(
                        world,
                        level,
                        owner,
                        Some(projectile_entity),
                        compensated_pos,
                    );
                }
            }
        });
    }
}

#[cfg(test)]
mod location_effect_tests {
    use super::*;
    use crate::entity::ai::test_support;
    use crate::plugin::api::events::EventPriority;
    use crate::plugin::api::events::entity::{AttributeAction, EntityAttributeChangeEvent};
    use crate::plugin::{BoxFuture, EventRwHandler};
    use crate::server::Server;
    use crate::test_support::TestServer;
    use pumpkin_data::dimension::Dimension;

    const SLOT: EquipmentSlot = EquipmentSlot::FEET;

    struct Listener<F>(F);

    impl<F: Fn(&mut EntityAttributeChangeEvent) + Send + Sync>
        EventRwHandler<EntityAttributeChangeEvent> for Listener<F>
    {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityAttributeChangeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move { (self.0)(event) })
        }
    }

    fn listen(
        server: &Arc<Server>,
        listener: impl Fn(&mut EntityAttributeChangeEvent) + Send + Sync + 'static,
    ) {
        server.plugin_manager.register_blocking(
            Arc::new(Listener(listener)),
            EventPriority::Normal,
            None,
        );
    }

    fn player(server: &TestServer) -> Arc<LivingEntity> {
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        Arc::new(test_support::living(&world, &EntityType::PLAYER))
    }

    /// Starts Soul Speed like `run_enchantment_location_changed` on soul sand.
    fn start(living: &LivingEntity, level: i32) {
        let enchantment = &Enchantment::SOUL_SPEED;
        let key = (SLOT, enchantment.id, 0);
        let activation = EnchantmentHelper::activate_location_effect(living, &key, enchantment);
        EnchantmentHelper::apply_location_effect(
            &enchantment.effects.location_changed[0].effect,
            living,
            living,
            &SLOT,
            level,
            Some(&activation),
        );
    }

    fn stop(living: &LivingEntity) {
        EnchantmentHelper::stop_location_based_effects_in_slot(living, &SLOT);
    }

    fn speed(living: &LivingEntity) -> Option<f64> {
        living
            .get_attribute_modifier(
                &Attributes::MOVEMENT_SPEED,
                "minecraft:enchantment.soul_speed/feet",
            )
            .map(|(amount, _)| amount)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn soul_speed_modifiers_last_as_long_as_the_effect() {
        let server = TestServer::new();
        let living = player(&server);
        start(&living, 3);
        assert!(speed(&living).is_some_and(|amount| amount > 0.0));
        stop(&living);
        assert_eq!(speed(&living), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_effect_a_listener_ends_while_asked_leaves_no_modifier() {
        let server = TestServer::new();
        let living = player(&server);
        let asked = Arc::new(AtomicU64::new(0));
        let (inner, counter) = (living.clone(), asked.clone());
        listen(&server, move |event| {
            if matches!(event.action, AttributeAction::AddModifier) {
                counter.fetch_add(1, Ordering::Relaxed);
                stop(&inner);
            }
        });
        start(&living, 3);
        assert_eq!(speed(&living), None);
        // The effect's second modifier is not asked about once it ended.
        assert_eq!(asked.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_effect_a_listener_restarts_while_asked_keeps_the_newer_level() {
        let server = TestServer::new();
        let expected = player(&server);
        start(&expected, 1);

        let living = player(&server);
        let (inner, nested) = (living.clone(), std::sync::atomic::AtomicBool::new(false));
        listen(&server, move |event| {
            if matches!(event.action, AttributeAction::AddModifier)
                && !nested.swap(true, Ordering::Relaxed)
            {
                stop(&inner);
                start(&inner, 1);
            }
        });
        start(&living, 3);
        assert_eq!(speed(&living), speed(&expected));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_modifier_a_plugin_keeps_goes_with_the_next_change() {
        let server = TestServer::new();
        let living = player(&server);
        start(&living, 3);
        let asked = AtomicU64::new(0);
        listen(&server, move |event| {
            event.cancelled = asked.fetch_add(1, Ordering::Relaxed) == 0;
        });
        stop(&living);
        assert!(speed(&living).is_some());
        // The tick only looks for running effects, so it does not ask over and over.
        EnchantmentHelper::stop_stale_location_effects(living.as_ref(), &living);
        assert!(speed(&living).is_some());
        stop(&living);
        assert_eq!(speed(&living), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_modifier_a_plugin_keeps_goes_with_the_next_block_after_unequipping() {
        let server = TestServer::new();
        let living = player(&server);
        start(&living, 3);
        let asked = AtomicU64::new(0);
        listen(&server, move |event| {
            event.cancelled = asked.fetch_add(1, Ordering::Relaxed) == 0;
        });
        stop(&living);
        assert!(speed(&living).is_some());
        EnchantmentHelper::run_location_changed_effects(living.as_ref());
        assert_eq!(speed(&living), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_effect_a_listener_restarts_while_it_ends_keeps_its_modifier() {
        let server = TestServer::new();
        let living = player(&server);
        start(&living, 3);
        let asked = Arc::new(AtomicU64::new(0));
        let (inner, counter) = (living.clone(), asked.clone());
        listen(&server, move |event| {
            if matches!(event.action, AttributeAction::RemoveModifier)
                && counter.fetch_add(1, Ordering::Relaxed) == 0
            {
                start(&inner, 3);
            }
        });
        stop(&living);
        assert!(speed(&living).is_some());
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        stop(&living);
        assert_eq!(speed(&living), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_modifier_a_listener_sets_while_asked_wins_over_the_effect() {
        let server = TestServer::new();
        let living = player(&server);
        let inner = living.clone();
        listen(&server, move |event| {
            if event.cause == AttributeCause::Plugin
                || event.attribute.id != Attributes::MOVEMENT_SPEED.id
                || !matches!(event.action, AttributeAction::AddModifier)
            {
                return;
            }
            let modifier = Modifier {
                id: event.modifier_id.clone().unwrap_or_default().into(),
                amount: 0.5,
                operation: Operation::AddValue,
            };
            inner.add_attribute_modifier(event.attribute, modifier, AttributeCause::Plugin);
        });
        start(&living, 3);
        assert_eq!(speed(&living), Some(0.5));
        stop(&living);
        assert_eq!(speed(&living), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restarted_effect_keeps_what_plugins_decided() {
        let server = TestServer::new();
        for veto in [false, true] {
            let living = player(&server);
            let asked = Arc::new(AtomicU64::new(0));
            let (id, counter) = (living.entity.entity_id, asked.clone());
            // Only the first answer differs, as for a plugin that decides once.
            listen(&server, move |event| {
                if event.entity_id == id
                    && event.attribute.id == Attributes::MOVEMENT_SPEED.id
                    && counter.fetch_add(1, Ordering::Relaxed) == 0
                {
                    event.value = 0.5;
                    event.cancelled = veto;
                }
            });
            let restart = |level| {
                EnchantmentHelper::restart_location_effects_in_slot(&living, &SLOT, || {
                    start(&living, level);
                });
            };
            let decided = (!veto).then_some(0.5);
            start(&living, 3);
            for _ in 0..2 {
                restart(3);
                assert_eq!(speed(&living), decided);
            }
            assert_eq!(asked.load(Ordering::Relaxed), 1);

            // Another level is a new request.
            restart(1);
            assert_eq!(asked.load(Ordering::Relaxed), 2);
            let level_one = speed(&living);
            assert!(level_one.is_some() && level_one != decided);

            // One taken off since is put back, like in vanilla.
            living.remove_attribute_modifier(
                &Attributes::MOVEMENT_SPEED,
                "minecraft:enchantment.soul_speed/feet",
                AttributeCause::Command,
            );
            restart(1);
            assert_eq!(speed(&living), level_one);

            // It ends when its conditions fail, e.g. in the air.
            EnchantmentHelper::restart_location_effects_in_slot(&living, &SLOT, || {});
            assert_eq!(speed(&living), None);
        }
    }
}
