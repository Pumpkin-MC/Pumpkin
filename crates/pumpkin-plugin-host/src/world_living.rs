use crate::{
    common::Hand,
    status_effect::{StatusEffectInstance, StatusEffectType},
};
use pumpkin_core::entity::{
    EntityBase, attributes::send_attribute_updates_for_living, living::LivingEntity as CoreLiving,
};
use pumpkin_data::{
    data_component_impl::EquipmentSlot as InternalEquipmentSlot, entity::EntityPose,
};
use pumpkin_macros::api;
use ref_cast::RefCast;
use std::sync::{Arc, atomic::Ordering};

pub const API_INTERFACE: &str = "world";

pub type Entity = Arc<dyn EntityBase>;
pub type LivingEntity = Arc<dyn EntityBase>;
pub type Mob = Arc<dyn EntityBase>;
#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

#[api(import = "attributes")]
pub type Attribute = crate::item_stack::Attribute;
#[api(structural, import = "attributes")]
pub type AttributeModifier = pumpkin_core::entity::attributes::Modifier;
#[api(import = "damage-types")]
pub type DamageType = pumpkin_data::damage::DamageType;

/// Equipment slots available on living entities (mobs, armor stands, players).
#[api]
#[derive(Clone, Copy)]
pub enum EquipmentSlot {
    MainHand,
    OffHand,
    Feet,
    Legs,
    Chest,
    Head,
    Body,
    Saddle,
}

impl From<EquipmentSlot> for InternalEquipmentSlot {
    fn from(slot: EquipmentSlot) -> Self {
        match slot {
            EquipmentSlot::MainHand => Self::MAIN_HAND,
            EquipmentSlot::OffHand => Self::OFF_HAND,
            EquipmentSlot::Feet => Self::FEET,
            EquipmentSlot::Legs => Self::LEGS,
            EquipmentSlot::Chest => Self::CHEST,
            EquipmentSlot::Head => Self::HEAD,
            EquipmentSlot::Body => Self::BODY,
            EquipmentSlot::Saddle => Self::SADDLE,
        }
    }
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct LivingEntityHandle(pub LivingEntity);

impl<'a> From<&'a LivingEntity> for &'a LivingEntityHandle {
    fn from(entity: &'a LivingEntity) -> Self {
        LivingEntityHandle::ref_cast(entity)
    }
}

/// Represents a living entity with health, combat stats, attributes, and equipment (mobs, players, armor stands).
#[api(resource, name = "living-entity", mapped)]
impl LivingEntityHandle {
    /// Converts back to the base entity handle.
    #[must_use]
    pub fn as_entity(&self) -> Entity {
        Arc::clone(&self.0)
    }

    /// Returns this living entity as a mob if it has AI/navigation, or none otherwise.
    #[must_use]
    pub fn as_mob(&self) -> Option<Mob> {
        self.0.get_mob().map(|_| Arc::clone(&self.0))
    }

    /// Returns whether this living entity is an AI-driven mob.
    #[must_use]
    pub fn is_mob(&self) -> bool {
        self.0.get_mob().is_some()
    }

    #[must_use]
    pub fn get_health(&self) -> f32 {
        self.0
            .get_living_entity()
            .map_or(0.0, |living| living.health.load())
    }

    pub fn set_health(&self, health: f32) {
        if let Some(living) = self.0.get_living_entity() {
            living.health.store(health);
        }
    }

    #[must_use]
    pub fn get_max_health(&self) -> f32 {
        self.0
            .get_living_entity()
            .map_or(0.0, CoreLiving::get_max_health)
    }

    pub fn set_max_health(&self, max_health: f32) {
        if let Some(living) = self.0.get_living_entity() {
            living.set_max_health(max_health);
        }
    }

    #[api(blocking)]
    pub fn heal(&self, amount: f32) {
        if let Some(player) = self.0.get_player() {
            player.heal(amount);
        } else if let Some(living) = self.0.get_living_entity() {
            living.heal(amount);
        }
    }

    #[api(blocking)]
    pub fn damage(&self, amount: f32, damage_type: DamageType) {
        self.0.damage(&*self.0, amount, damage_type);
    }

    #[must_use]
    pub fn is_dead(&self) -> bool {
        self.0.get_living_entity().map_or_else(
            || self.0.get_entity().removal_reason.load().is_some(),
            |living| living.dead.load(Ordering::Relaxed),
        )
    }

    /// Gets the remaining hurt invulnerability ticks (`noDamageTicks`) on this living entity.
    #[must_use]
    pub fn get_no_damage_ticks(&self) -> i32 {
        self.0
            .get_living_entity()
            .map_or(0, |living| living.hurt_cooldown.load(Ordering::Relaxed))
    }

    /// Sets the remaining hurt invulnerability ticks (`noDamageTicks`) on this living entity.
    pub fn set_no_damage_ticks(&self, ticks: i32) {
        if let Some(living) = self.0.get_living_entity() {
            living.hurt_cooldown.store(ticks, Ordering::Relaxed);
        }
    }

    /// Gets the amount of damage last received by this living entity during its current hurt cooldown.
    #[must_use]
    pub fn get_last_damage(&self) -> f32 {
        self.0
            .get_living_entity()
            .map_or(0.0, |living| living.last_damage_taken.load())
    }

    /// Sets the amount of damage last received by this living entity.
    pub fn set_last_damage(&self, damage: f32) {
        if let Some(living) = self.0.get_living_entity() {
            living.last_damage_taken.store(damage);
        }
    }

    /// Returns the number of ticks this living entity has been dying. It stays 0 until the entity dies, unless a
    /// plugin set it.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn get_death_ticks(&self) -> i32 {
        self.0.get_living_entity().map_or(0, |living| {
            i32::from(living.death_time.load(Ordering::Relaxed))
        })
    }

    /// Sets the number of ticks this living entity has been dying, clamped to 0..=255. A dead entity leaves the
    /// world once this reaches 20. Does nothing on players, who stay until they respawn.
    #[api(since = "0.3.0")]
    pub fn set_death_ticks(&self, ticks: i32) {
        // A player's counter also times its removal for Bedrock viewers, so plugins leave it alone.
        if self.0.get_player().is_some() {
            return;
        }
        if let Some(living) = self.0.get_living_entity() {
            living
                .death_time
                .store(ticks.clamp(0, i32::from(u8::MAX)) as u8, Ordering::Relaxed);
        }
    }

    #[must_use]
    pub fn get_absorption(&self) -> f32 {
        self.0
            .get_living_entity()
            .map_or(0.0, |living| living.absorption.load())
    }

    pub fn set_absorption(&self, amount: f32) {
        if let Some(living) = self.0.get_living_entity() {
            living.absorption.store(amount);
        }
    }

    #[must_use]
    pub fn get_attribute_value(&self, attr: Attribute) -> f64 {
        self.0
            .get_living_entity()
            .map_or(attr.default_value, |living| {
                living.get_attribute_value(attr)
            })
    }

    #[must_use]
    pub fn get_attribute_base(&self, attr: Attribute) -> f64 {
        self.0
            .get_living_entity()
            .map_or(attr.default_value, |living| living.get_attribute_base(attr))
    }

    pub fn set_attribute_base(&self, attr: Attribute, value: f64) {
        if let Some(living) = self.0.get_living_entity() {
            living.set_attribute_base(attr, value);
            send_attribute_updates_for_living(living, vec![attr.clone()]);
        }
    }

    pub fn add_attribute_modifier(&self, attr: Attribute, modifier: AttributeModifier) {
        if let Some(living) = self.0.get_living_entity() {
            living.update_attribute(attr, |inst| inst.add_or_replace_modifier(modifier));
            send_attribute_updates_for_living(living, vec![attr.clone()]);
        }
    }

    pub fn remove_attribute_modifier(&self, attr: Attribute, id: &str) {
        if let Some(living) = self.0.get_living_entity() {
            living.update_attribute(attr, |inst| inst.remove_modifier(id));
            send_attribute_updates_for_living(living, vec![attr.clone()]);
        }
    }

    #[must_use]
    pub fn get_attribute_modifiers(&self, attr: Attribute) -> Vec<AttributeModifier> {
        if let Some(living) = self.0.get_living_entity() {
            let map = living
                .attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(inst) = map.get(&attr.id) {
                return inst.modifiers.clone();
            }
        }
        Vec::new()
    }

    pub fn reset_attribute(&self, attr: Attribute) {
        if let Some(living) = self.0.get_living_entity() {
            {
                let mut map = living
                    .attributes
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.remove(&attr.id)
            };
            send_attribute_updates_for_living(living, vec![attr.clone()]);
        }
    }

    pub fn reset_all_attributes(&self) {
        if let Some(living) = self.0.get_living_entity() {
            living.reset_effects_and_attributes();
        }
    }

    #[must_use]
    pub fn get_equipment(&self, slot: EquipmentSlot) -> Option<ItemStack> {
        let living = self.0.get_living_entity()?;
        let slot: InternalEquipmentSlot = slot.into();
        let equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stack = equipment.get(&slot);
        (!stack.is_empty()).then(|| Arc::new(tokio::sync::Mutex::new(stack)))
    }

    pub async fn set_equipment(&self, slot: EquipmentSlot, stack: Option<ItemStack>) {
        let item_stack = match stack {
            Some(stack_res) => stack_res.lock().await.clone(),
            None => pumpkin_data::item_stack::ItemStack::EMPTY.clone(),
        };
        if let Some(living) = self.0.get_living_entity() {
            let slot: InternalEquipmentSlot = slot.into();
            {
                let mut equipment = living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                equipment.put(&slot, item_stack.clone())
            };
            living.send_equipment_changes(&[(slot, item_stack)]);
        }
    }

    pub fn clear_equipment(&self) {
        if let Some(living) = self.0.get_living_entity() {
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slots_to_clear: Vec<(InternalEquipmentSlot, pumpkin_data::item_stack::ItemStack)> =
                equipment
                    .equipment
                    .drain()
                    .map(|(slot, _)| (slot, pumpkin_data::item_stack::ItemStack::EMPTY.clone()))
                    .collect();
            drop(equipment);

            living.send_equipment_changes(&slots_to_clear);
        }
    }

    /// Gives a status effect to this living entity.
    #[api(blocking)]
    pub fn add_effect(&self, effect: StatusEffectInstance) {
        let effect = pumpkin_data::potion::Effect {
            effect_type: effect.effect_type.effect(),
            duration: effect.duration as i32,
            amplifier: effect.amplifier,
            ambient: effect.ambient,
            show_particles: effect.show_particles,
            show_icon: effect.show_icon,
            blend: false,
        };
        if let Some(living) = self.0.get_living_entity() {
            living.add_effect(effect);
        }
    }

    /// Removes a status effect from this living entity. Returns true if an effect was removed.
    #[must_use]
    pub fn remove_effect(&self, effect: StatusEffectType) -> bool {
        self.0
            .get_living_entity()
            .is_some_and(|living| living.remove_effect(effect.effect()))
    }

    /// Checks if this living entity currently has the specified status effect.
    #[must_use]
    pub fn has_effect(&self, effect: StatusEffectType) -> bool {
        self.0
            .get_living_entity()
            .is_some_and(|living| living.has_effect(effect.effect()))
    }

    /// Gets the active instance of the specified status effect on this living entity, if present.
    #[must_use]
    pub fn get_effect(&self, effect: StatusEffectType) -> Option<StatusEffectInstance> {
        let living = self.0.get_living_entity()?;
        let eff = living.get_effect(effect.effect())?;
        StatusEffectInstance::try_from(&eff).ok()
    }

    /// Gets all active status effect instances on this living entity.
    #[must_use]
    pub fn get_active_effects(&self) -> Vec<StatusEffectInstance> {
        let Some(living) = self.0.get_living_entity() else {
            return Vec::new();
        };
        let effects = living
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        effects
            .values()
            .filter_map(|effect| StatusEffectInstance::try_from(effect).ok())
            .collect()
    }

    /// Clears all active status effects and resets modified attributes on this living entity.
    #[api(blocking)]
    pub fn clear_effects(&self) {
        if let Some(living) = self.0.get_living_entity() {
            living.reset_effects_and_attributes();
        }
    }

    /// Returns whether this living entity is trying to jump or swim up this tick. Not tracked for players.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn is_jumping(&self) -> bool {
        self.0
            .get_living_entity()
            .is_some_and(|living| living.jumping.load(Ordering::Relaxed))
    }

    /// Returns whether this living entity is currently climbing (e.g. on a ladder or vine).
    #[must_use]
    pub fn is_climbing(&self) -> bool {
        self.0
            .get_living_entity()
            .is_some_and(|living| living.climbing.load(Ordering::Relaxed))
    }

    /// Returns whether this living entity is currently gliding (e.g. with an elytra).
    #[must_use]
    pub fn is_gliding(&self) -> bool {
        self.0.get_entity().fall_flying.load(Ordering::Relaxed)
    }

    /// Returns whether this living entity is currently executing a Riptide spin attack.
    #[must_use]
    pub fn is_riptiding(&self) -> bool {
        self.0
            .get_living_entity()
            .is_some_and(CoreLiving::is_auto_spin_attack)
    }

    /// Returns whether this living entity is currently sleeping.
    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.0.get_entity().pose.load() == EntityPose::Sleeping
    }

    /// Returns whether this living entity is actively blocking with a shield or blocking item.
    #[must_use]
    pub fn is_blocking(&self) -> bool {
        self.0
            .get_living_entity()
            .is_some_and(CoreLiving::is_blocking)
    }

    /// Broadcasts an arm-swing animation for the specified hand.
    #[api(blocking)]
    pub fn swing_hand(&self, hand: Hand) {
        if let Some(player) = self.0.get_player() {
            player.swing_hand(hand, true);
        } else if let Some(living) = self.0.get_living_entity() {
            match hand {
                Hand::Left => living.swing_off_hand(),
                Hand::Right => living.swing_hand(),
            }
        }
    }

    #[must_use]
    pub fn get_age(&self) -> i32 {
        self.0
            .get_living_entity()
            .map_or(0, |living| living.entity.age.load(Ordering::Relaxed))
    }

    pub fn set_age(&self, age: i32) {
        if let Some(living) = self.0.get_living_entity() {
            living.entity.age.store(age, Ordering::Relaxed);
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn send_system_message(&self, message: TextComponent) {
        if let Some(player) = self.0.get_player() {
            player.send_system_message(&message);
        }
    }
}
