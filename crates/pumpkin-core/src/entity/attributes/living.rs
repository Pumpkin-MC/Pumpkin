//! The attributes of a living entity: changing them, equipment modifiers and syncing.

use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::{AttributeModifiersImpl, EnchantmentsImpl, EquipmentSlot};
use pumpkin_data::item_stack::ItemStack;

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use pumpkin_util::stack_list::StackList;
use std::sync::atomic::Ordering;

use pumpkin_protocol::bedrock::client::update_attributes::CUpdateAttributes as BeUpdateAttributes;
use pumpkin_protocol::java::client::play::CUpdateAttributes as JeUpdateAttributes;

use super::{
    ATTRIBUTE_COUNT, AttributeInstance, Modifier, ModifierId, ModifierOperation, ModifierSpec,
    attribute_modifier_slot_matches, attributes_by_id, bedrock_attribute_update,
    bedrock_synced_attributes, get_attribute_behaviour, java_attribute_update,
};
use crate::entity::player::Player;
use crate::net::ClientPlatform;
use crate::plugin::api::events::entity::{
    AttributeAction, AttributeCause, AttributeItemCause, EntityAttributeChangeEvent,
};
use pumpkin_protocol::bedrock::client::add_actor::SyncedAttribute;

/// Marks a [`LivingEntity`] as reading its saved NBT until dropped.
pub struct NbtLoad<'a>(&'a LivingEntity);

impl Drop for NbtLoad<'_> {
    fn drop(&mut self) {
        self.0.loading_nbt.store(false, Ordering::Relaxed);
    }
}

impl LivingEntity {
    /// Restores saved state without asking plugins: attribute changes made while the
    /// returned guard lives, like a mob's baby or size bonus, fire no
    /// `EntityAttributeChangeEvent`.
    #[must_use]
    pub fn load_nbt(&self) -> NbtLoad<'_> {
        self.loading_nbt.store(true, Ordering::Relaxed);
        NbtLoad(self)
    }

    /// Applies item `attribute_modifiers` for the given slots and notifies clients.
    ///
    /// The local HUD armor bar is driven by `minecraft:armor` / `minecraft:armor_toughness`
    /// on `UPDATE_ATTRIBUTES`, not by `SET_EQUIPMENT`.
    pub fn apply_and_send_equipment_attribute_modifiers(
        &self,
        equipment: &[(EquipmentSlot, ItemStack)],
    ) {
        for (slot, stack) in equipment {
            self.apply_equipment_slot_attribute_modifiers(slot, stack);
        }
    }

    /// Re-applies modifiers from every currently equipped stack without notifying clients.
    pub fn apply_current_equipment_attribute_modifiers(&self) {
        for (slot, stack) in &self.snapshot_equipped_stacks() {
            self.apply_equipment_slot_attribute_modifiers(slot, stack);
        }
    }

    /// Re-applies modifiers from every currently equipped stack and sends updates.
    pub fn send_current_equipment_attribute_modifiers(&self) {
        self.apply_and_send_equipment_attribute_modifiers(&self.snapshot_equipped_stacks());
    }

    /// Every slot, like vanilla `collectEquipmentChanges`: empty slots still holding modifiers
    /// included, and a player's main hand, which lives in its inventory.
    fn snapshot_equipped_stacks(&self) -> Vec<(EquipmentSlot, ItemStack)> {
        let mut stacks: Vec<(EquipmentSlot, ItemStack)> = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .equipment
            .iter()
            .map(|(slot, stack)| (slot.clone(), stack.clone()))
            .collect();
        if let Some(player) = self
            .entity
            .world
            .load()
            .get_player_by_id(self.entity.entity_id)
        {
            stacks.retain(|(slot, _)| !matches!(slot, EquipmentSlot::MainHand(_)));
            stacks.push((EquipmentSlot::MAIN_HAND, player.inventory.held_item()));
        }
        let tracked: Vec<EquipmentSlot> = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        for slot in tracked {
            if !stacks.iter().any(|(held, _)| *held == slot) {
                stacks.push((slot, ItemStack::EMPTY.clone()));
            }
        }
        stacks
    }

    /// Vanilla respawn builds a fresh player keeping only base values: every modifier goes.
    ///
    /// Except the ones of active effects: those go with their effect when the respawn clears
    /// it (`EffectCause::Death`), so an effect a plugin keeps keeps its modifiers too.
    pub fn clear_attribute_modifiers(&self) {
        // The powder snow slow is gone too, so it is set again on the next tick.
        self.powder_snow_slow_ticks.store(0, Ordering::Relaxed);
        self.equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let effect_modifiers: Vec<(u8, &'static str)> = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .flat_map(|effect_type| effect_type.attribute_modifiers)
            .map(|modifier| (modifier.attribute.id, modifier.id))
            .collect();
        let owned_by_effect = |attribute: u8, id: &str| {
            effect_modifiers
                .iter()
                .any(|&(owner, owned)| owner == attribute && owned == id)
        };
        for (&attribute, instance) in self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
        {
            instance
                .permanent_modifiers
                .retain(|id| owned_by_effect(attribute, id));
            let before = instance.modifiers.len();
            instance
                .modifiers
                .retain(|modifier| owned_by_effect(attribute, &modifier.id));
            if instance.modifiers.len() != before {
                instance.mark_dirty();
            }
        }
    }

    /// Vanilla `ItemStack.forEachModifier`: the item's own modifiers, then its enchantments'.
    ///
    /// Modifiers the slot already has and still wants (a durability-only change) stay as
    /// they are, without asking plugins again; the others are removed, and the new ones added.
    fn apply_equipment_slot_attribute_modifiers(&self, slot: &EquipmentSlot, stack: &ItemStack) {
        let previous = {
            let mut map = self
                .equipment_attribute_modifier_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(slot).unwrap_or_default()
        };
        let desired = Self::equipment_modifiers(slot, stack);
        let wanted = |attr_id: u8, id: &str| {
            desired
                .iter()
                .any(|(attribute, modifier, _)| attribute.id == attr_id && *modifier.id == *id)
        };

        // A removal a plugin cancels stays tracked, so the next change can still take it off.
        let mut applied = Vec::new();
        for (attr_id, modifier_id) in &previous {
            if wanted(*attr_id, modifier_id) {
                continue;
            }
            if let Some(attr) = attributes_by_id(*attr_id)
                && !self.remove_attribute_modifier(
                    attr,
                    modifier_id,
                    AttributeCause::Item(AttributeItemCause::Equipment),
                )
                && self.get_attribute_modifier(attr, modifier_id).is_some()
            {
                applied.push((*attr_id, modifier_id.clone()));
            }
        }

        for (attribute, modifier, cause) in desired {
            let id = modifier.id.clone();
            // Re-adding an unchanged modifier asks nobody; one a plugin keeps from changing
            // stays tracked like a cancelled removal.
            if self.add_attribute_modifier(attribute, modifier, cause)
                || (previous
                    .iter()
                    .any(|(attr_id, kept)| *attr_id == attribute.id && *kept == id)
                    && self.get_attribute_modifier(attribute, &id).is_some())
            {
                applied.push((attribute.id, id));
            }
        }

        self.track_equipment_modifiers(slot, applied);
    }

    /// The modifiers `stack` gives in `slot`: its own, then its enchantments'.
    fn equipment_modifiers(
        slot: &EquipmentSlot,
        stack: &ItemStack,
    ) -> Vec<(&'static Attributes, Modifier, AttributeCause)> {
        let mut desired = Vec::new();
        // A broken item gives nothing.
        if stack.is_empty() || stack.is_broken() {
            return desired;
        }
        let modifiers = stack.get_data_component::<AttributeModifiersImpl>();
        for item_mod in modifiers.iter().flat_map(|m| m.attribute_modifiers.iter()) {
            if !attribute_modifier_slot_matches(&item_mod.slot, slot) {
                continue;
            }
            desired.push((
                item_mod.r#type,
                Modifier {
                    id: item_mod.id.clone(),
                    amount: item_mod.amount,
                    operation: item_mod.operation,
                },
                AttributeCause::Item(AttributeItemCause::Equipment),
            ));
        }

        // Vanilla `EnchantmentAttributeEffect`: one modifier per slot, id suffixed with it.
        let enchantments = stack.get_data_component::<EnchantmentsImpl>();
        for (enchantment, level) in enchantments.iter().flat_map(|e| e.enchantment.iter()) {
            if !enchantment
                .slots
                .iter()
                .any(|enchantment_slot| attribute_modifier_slot_matches(enchantment_slot, slot))
            {
                continue;
            }
            for effect in enchantment.effects.attributes {
                let id: ModifierId = format!("{}/{}", effect.id, slot.to_name()).into();
                desired.push((
                    effect.attribute,
                    Modifier {
                        id,
                        amount: f64::from(effect.amount.calculate(*level)),
                        operation: effect.operation,
                    },
                    AttributeCause::Item(AttributeItemCause::Enchantment),
                ));
            }
        }
        desired
    }

    fn track_equipment_modifiers(&self, slot: &EquipmentSlot, applied: Vec<(u8, ModifierId)>) {
        if !applied.is_empty() {
            self.equipment_attribute_modifier_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(slot.clone(), applied);
        }
    }

    /// Convenience helper to mutate an attribute instance. Automatically inserts
    /// a new instance populated from the registry base if needed.
    ///
    /// `f` marks the instance dirty itself (the `AttributeInstance` mutators do), so a change
    /// that leaves the value as it was, like re-adding the same modifier, does not resync.
    pub fn update_attribute<F: FnOnce(&mut AttributeInstance)>(
        &self,
        attribute: &Attributes,
        f: F,
    ) {
        let mut map = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let inst = map.entry(attribute.id).or_insert_with(|| {
            let base = self
                .entity
                .entity_type
                .attributes
                .iter()
                .find(|a| a.0.id == attribute.id)
                .map_or_else(
                    || {
                        tracing::debug!(
                            "Entity type {} has no base value for attribute {}; falling back to default {}",
                            self.entity.entity_type.resource_name,
                            attribute.name,
                            attribute.default_value,
                        );
                        attribute.default_value
                    },
                    |a| a.1,
                );
            AttributeInstance::new(base)
        });

        f(inst);
    }

    /// Vanilla `refreshDirtyAttributes`: reports every attribute modified since the last refresh.
    pub(crate) fn refresh_dirty_attributes(&self, caller: &dyn EntityBase) {
        // Runs every tick: a read lock, a plain load before the swap that dirties the line, and
        // a stack list (one slot per attribute) instead of a heap one.
        let updated = StackList::<u8, ATTRIBUTE_COUNT>::collect(
            0,
            self.attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|(_, instance)| {
                    instance.updated.load(Ordering::Relaxed)
                        && instance.updated.swap(false, Ordering::Relaxed)
                })
                .map(|(id, _)| *id),
        );
        for &attribute in updated.iter() {
            self.on_attribute_updated(caller, attribute);
        }
        if let Some(mob) = caller.get_mob() {
            for &attribute in updated.iter() {
                mob.get_mob_entity().on_attribute_updated(attribute);
            }
        }
    }

    /// Vanilla `LivingEntity.onAttributeUpdated`. Scale is handled by `update_scale` every tick.
    fn on_attribute_updated(&self, caller: &dyn EntityBase, attribute: u8) {
        if let Some(behaviour) = get_attribute_behaviour(attribute) {
            behaviour.on_updated(self, caller);
        }
    }

    /// Vanilla `ServerEntity.sendDirtyEntityData` for attributes: sends the ones changed since
    /// the last call to the entity's viewers and, for a player, to itself.
    pub fn send_dirty_attributes(&self) {
        // One slot per attribute plus absorption, on the stack.
        let mut changed = StackList::<&'static Attributes, { ATTRIBUTE_COUNT + 1 }>::collect(
            &Attributes::ALL[0],
            self.attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|(_, instance)| {
                    instance.synced.load(Ordering::Relaxed)
                        && instance.synced.swap(false, Ordering::Relaxed)
                })
                .filter_map(|(id, _)| attributes_by_id(*id)),
        );
        // Bedrock also resyncs absorption, which it carries on `MAX_ABSORPTION`:
        // one list, Java sends its first `java_len` entries.
        let java_len = changed.len();
        if self.absorption_synced.load(Ordering::Relaxed)
            && self.absorption_synced.swap(false, Ordering::Relaxed)
            && !changed
                .iter()
                .any(|attribute| attribute.id == Attributes::MAX_ABSORPTION.id)
        {
            changed.push(&Attributes::MAX_ABSORPTION);
        }
        if changed.is_empty() {
            return;
        }
        let packets = || {
            (
                java_attribute_update(self, &changed[..java_len]),
                bedrock_attribute_update(self, &changed),
            )
        };
        let world = self.entity.world.load();
        let tracked = world
            .entity_tracker
            .get_tracked_entity(self.entity.entity_id);
        if let Some(tracked) = &tracked {
            let player = tracked.entity.get_player();
            if player.is_none() && !tracked.has_viewers() {
                return;
            }
            let (java, bedrock) = packets();
            if let Some(java) = &java {
                tracked.send_to_tracking_players(java, &world);
            }
            if let Some(bedrock) = &bedrock {
                tracked.send_to_tracking_players_bedrock(bedrock, &world);
            }
            if let Some(player) = player {
                send_to_self(player, java.as_ref(), bedrock.as_ref());
            }
        } else if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            let (java, bedrock) = packets();
            send_to_self(&player, java.as_ref(), bedrock.as_ref());
        }
    }

    /// Drops every modifier and restores the entity type's base value. `false` when a
    /// plugin cancels.
    ///
    /// Plugins are asked about the base value (`SetBase`, whose value they may change) and
    /// each modifier (`RemoveModifier`) before anything changes, so any veto leaves the
    /// attribute as it was. A reset that changes nothing asks nobody.
    pub fn reset_attribute(&self, attribute: &Attributes, cause: AttributeCause) -> bool {
        let default_base = self.default_attribute_base(attribute);
        let Some((old_base, modifiers)) = self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&attribute.id)
            .map(|instance| {
                (
                    instance.base_value,
                    instance
                        .modifiers
                        .iter()
                        .map(|modifier| modifier.id.clone())
                        .collect::<Vec<ModifierId>>(),
                )
            })
        else {
            // Vanilla `AttributeMap.getInstance` is null for attributes the type lacks.
            return true;
        };
        let base_unchanged = old_base.to_bits() == default_base.to_bits();
        if base_unchanged && modifiers.is_empty() {
            return true;
        }
        let base = if base_unchanged {
            default_base
        } else {
            let Some(base) = self.attribute_event(
                attribute,
                AttributeAction::SetBase,
                cause,
                default_base,
                None,
                Some(old_base),
            ) else {
                return false;
            };
            base
        };
        if !modifiers
            .iter()
            .all(|id| self.approves_modifier_removal(attribute, id, cause))
        {
            return false;
        }

        if attribute.id == Attributes::MOVEMENT_SPEED.id {
            self.powder_snow_slow_ticks.store(0, Ordering::Relaxed);
        }
        if let Some(instance) = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&attribute.id)
        {
            instance.base_value = base;
            instance.modifiers.clear();
            instance.permanent_modifiers.clear();
            // Health and absorption get clamped like after any other change.
            instance.mark_dirty();
        }
        true
    }

    /// Queues every attribute for the next sync, for a client that dropped them.
    pub fn sync_all_attributes(&self) {
        for instance in self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
        {
            instance.synced.store(true, Ordering::Relaxed);
        }
    }

    fn all_attributes(&self) -> Vec<&'static Attributes> {
        self.attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .filter_map(|id| attributes_by_id(*id))
            .collect()
    }

    /// Vanilla `getSyncableAttributes`, for a player that starts seeing this entity.
    pub fn pairing_attributes_packet(&self) -> Option<JeUpdateAttributes> {
        java_attribute_update(self, &self.all_attributes())
    }

    /// The `AddActor` attribute list for a Bedrock player that starts seeing this entity.
    pub fn bedrock_pairing_attributes(&self) -> Vec<SyncedAttribute> {
        bedrock_synced_attributes(self, &self.all_attributes())
    }

    /// Follow-up attribute update for a Bedrock spawn packet without an attribute list.
    pub fn bedrock_pairing_attributes_packet(&self) -> Option<BeUpdateAttributes> {
        bedrock_attribute_update(self, &self.all_attributes())
    }

    /// Returns the computed value for `attribute` using the local instance, falling back
    /// to `attribute.default_value` if no local instance exists.
    pub fn get_attribute_value(&self, attribute: &Attributes) -> f64 {
        self.attributes.value(attribute)
    }

    /// Returns the base attribute value for `attribute` for this entity's type.
    pub fn get_attribute_base(&self, attribute: &Attributes) -> f64 {
        // Check the local base value first (could be modified)
        let map = self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(instance) = map.get(&attribute.id) {
            return instance.base_value;
        }
        drop(map);
        self.default_attribute_base(attribute)
    }

    /// The entity type's base value for `attribute`, or the attribute's own default.
    pub fn default_attribute_base(&self, attribute: &Attributes) -> f64 {
        self.entity
            .entity_type
            .attributes
            .iter()
            .find(|a| a.0.id == attribute.id)
            .map_or(attribute.default_value, |a| a.1)
    }

    /// Asks plugins about an attribute change: `None` when cancelled, else the value to use.
    fn attribute_event(
        &self,
        attribute: &Attributes,
        action: AttributeAction,
        cause: AttributeCause,
        value: f64,
        modifier: Option<(&str, ModifierOperation)>,
        old_value: Option<f64>,
    ) -> Option<f64> {
        let unchanged = Some(value);
        if self.loading_nbt.load(Ordering::Relaxed) {
            return unchanged;
        }
        let Some(server) = self.entity.world.load().server.upgrade() else {
            return unchanged;
        };
        if !server
            .plugin_manager
            .has_handlers::<EntityAttributeChangeEvent>()
        {
            return unchanged;
        }
        let Some(attribute) = attributes_by_id(attribute.id) else {
            return unchanged;
        };
        let event = server.plugin_manager.fire_blocking(
            &server,
            EntityAttributeChangeEvent::new(
                self.entity.entity_id,
                attribute,
                action,
                cause,
                value,
                modifier.map(|(id, _)| id.to_owned()),
                modifier.map(|(_, operation)| operation),
                old_value,
            ),
        );
        (!event.cancelled).then_some(event.value)
    }

    /// Amount and operation of the modifier `id`, if the attribute has it.
    pub fn get_attribute_modifier(
        &self,
        attribute: &Attributes,
        id: &str,
    ) -> Option<(f64, ModifierOperation)> {
        self.attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&attribute.id)?
            .modifiers
            .iter()
            .find(|modifier| &*modifier.id == id)
            .map(|modifier| (modifier.amount, modifier.operation))
    }

    /// Adds `modifier`, replacing one with the same id. `false` when a plugin cancels.
    pub fn add_attribute_modifier(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
    ) -> bool {
        self.add_modifier_as(attribute, modifier, false, cause)
    }

    /// Like [`Self::add_attribute_modifier`], and saved with the entity.
    pub fn add_permanent_attribute_modifier(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        cause: AttributeCause,
    ) -> bool {
        self.add_modifier_as(attribute, modifier, true, cause)
    }

    fn add_modifier_as(
        &self,
        attribute: &Attributes,
        modifier: Modifier,
        permanent: bool,
        cause: AttributeCause,
    ) -> bool {
        // Vanilla `AttributeMap.getInstance` is null for attributes the type lacks.
        if !self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&attribute.id)
        {
            return false;
        }
        let old = self.get_attribute_modifier(attribute, &modifier.id);
        // Re-adding the same modifier changes nothing, so plugins are not asked.
        let unchanged = old.is_some_and(|(amount, operation)| {
            amount.to_bits() == modifier.amount.to_bits() && operation == modifier.operation
        });
        let amount = if unchanged {
            modifier.amount
        } else {
            let Some(amount) = self.attribute_event(
                attribute,
                AttributeAction::AddModifier,
                cause,
                modifier.amount,
                Some((&modifier.id, modifier.operation)),
                old.map(|(amount, _)| amount),
            ) else {
                return false;
            };
            amount
        };
        let modifier = Modifier { amount, ..modifier };
        self.update_attribute(attribute, |inst| {
            if permanent {
                inst.add_or_replace_permanent_modifier(modifier);
            } else {
                inst.add_or_replace_modifier(modifier);
            }
        });
        true
    }

    /// Adds `spec` when `enabled`, else removes it. `false` when a plugin cancels.
    pub fn toggle_modifier(
        &self,
        spec: &ModifierSpec,
        enabled: bool,
        cause: AttributeCause,
    ) -> bool {
        self.toggle_modifier_amount(spec, enabled.then_some(spec.amount), cause)
    }

    /// Adds `spec` with `amount`, or removes it for `None`. `false` when a plugin cancels.
    pub fn toggle_modifier_amount(
        &self,
        spec: &ModifierSpec,
        amount: Option<f64>,
        cause: AttributeCause,
    ) -> bool {
        // Already as asked (the vanilla callers' `hasModifier` check): no modifier to build,
        // no plugin event.
        let current = self.get_attribute_modifier(spec.attribute, spec.id);
        if current.map(|(amount, operation)| (amount.to_bits(), operation))
            == amount.map(|amount| (amount.to_bits(), spec.operation))
        {
            return true;
        }
        amount.map_or_else(
            // Removing a modifier the attribute does not have is no failure.
            || {
                self.remove_attribute_modifier(spec.attribute, spec.id, cause)
                    || self
                        .get_attribute_modifier(spec.attribute, spec.id)
                        .is_none()
            },
            |amount| {
                self.add_modifier_as(spec.attribute, spec.modifier(amount), spec.permanent, cause)
            },
        )
    }

    /// `false` when the attribute does not have it or a plugin cancels.
    pub fn remove_attribute_modifier(
        &self,
        attribute: &Attributes,
        id: &str,
        cause: AttributeCause,
    ) -> bool {
        if self.get_attribute_modifier(attribute, id).is_none()
            || !self.approves_modifier_removal(attribute, id, cause)
        {
            return false;
        }
        self.remove_modifier_unchecked(attribute, id);
        true
    }

    /// Asks plugins whether the modifier `id` may go, without removing it yet: `true` when
    /// approved or when the attribute does not have it. Lets a caller resolve every veto
    /// before it commits a change that takes several modifiers with it, like an effect ending.
    pub(crate) fn approves_modifier_removal(
        &self,
        attribute: &Attributes,
        id: &str,
        cause: AttributeCause,
    ) -> bool {
        let Some((amount, operation)) = self.get_attribute_modifier(attribute, id) else {
            return true;
        };
        self.attribute_event(
            attribute,
            AttributeAction::RemoveModifier,
            cause,
            amount,
            Some((id, operation)),
            Some(amount),
        )
        .is_some()
    }

    /// Removes the modifier `id` without asking plugins, after
    /// [`Self::approves_modifier_removal`].
    pub(crate) fn remove_modifier_unchecked(&self, attribute: &Attributes, id: &str) {
        if let Some(instance) = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&attribute.id)
        {
            instance.remove_modifier(id);
        }
    }

    /// Sets the base value, inserting the attribute if needed. `false` when a plugin cancels.
    pub fn set_attribute_base(
        &self,
        attribute: &Attributes,
        new_base: f64,
        cause: AttributeCause,
    ) -> bool {
        let old = self.get_attribute_base(attribute);
        let new_base = if old.to_bits() == new_base.to_bits() {
            new_base
        } else {
            let Some(value) = self.attribute_event(
                attribute,
                AttributeAction::SetBase,
                cause,
                new_base,
                None,
                Some(old),
            ) else {
                return false;
            };
            value
        };
        let mut map = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(inst) = map.get_mut(&attribute.id) {
            if inst.base_value.to_bits() != new_base.to_bits() {
                inst.base_value = new_base;
                inst.mark_dirty();
            }
        } else {
            let ai = AttributeInstance::new(new_base);
            ai.mark_dirty();
            map.insert(attribute.id, ai);
        }
        true
    }
}

fn send_to_self(
    player: &Player,
    java: Option<&JeUpdateAttributes>,
    bedrock: Option<&BeUpdateAttributes>,
) {
    match player.client.as_ref() {
        ClientPlatform::Java(client) => {
            if let Some(java) = java {
                client.try_send_packet(java);
            }
        }
        ClientPlatform::Bedrock(client) => {
            if let Some(bedrock) = bedrock
                && let Ok(data) = client.serialize_packet(bedrock)
            {
                player.client.try_enqueue_packet_data(data);
            }
        }
        ClientPlatform::SimulatedPlayer(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    use super::*;
    use crate::entity::Entity;
    use crate::plugin::api::events::EventPriority;
    use crate::plugin::api::events::entity::AttributeMobCause;
    use crate::plugin::{BoxFuture, EventRwHandler, Payload};
    use crate::server::Server;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Listener<F>(F);

    impl<E: Payload, F: Fn(&mut E) + Send + Sync> EventRwHandler<E> for Listener<F> {
        fn handle<'a>(&'a self, _server: &'a Arc<Server>, event: &'a mut E) -> BoxFuture<'a, ()> {
            Box::pin(async move { (self.0)(event) })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn enchantment_attributes_follow_the_slot_they_are_held_in() -> TestResult {
        use pumpkin_data::Enchantment;
        use pumpkin_data::item::Item;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PLAYER,
        ));
        let mut pickaxe = ItemStack::new(1, &Item::DIAMOND_PICKAXE);
        pickaxe.add_enchantment(&Enchantment::EFFICIENCY, 3);
        let mining = &Attributes::MINING_EFFICIENCY;

        living.apply_and_send_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            pickaxe.clone(),
        )]);
        // Vanilla `EnchantmentAttributeEffect.makeId`; Efficiency III gives 3² + 1.
        assert_eq!(
            living.get_attribute_modifier(mining, "minecraft:enchantment.efficiency/mainhand"),
            Some((10.0, ModifierOperation::AddValue))
        );

        // Efficiency only counts in the main hand.
        living.apply_and_send_equipment_attribute_modifiers(&[
            (EquipmentSlot::MAIN_HAND, ItemStack::EMPTY.clone()),
            (EquipmentSlot::OFF_HAND, pickaxe),
        ]);
        assert_eq!(
            living.get_attribute_value(mining).to_bits(),
            0.0f64.to_bits()
        );

        // Vanilla `AttributeMap.getInstance` is null for an attribute the type lacks.
        let zombie = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ZOMBIE,
        ));
        zombie.apply_and_send_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::DIAMOND_SWORD),
        )]);
        assert!(
            !zombie
                .attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&Attributes::ATTACK_SPEED.id)
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_attributes_carry_current_health_and_absorption() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));
        living.health.store(4.0);
        living.set_absorption(2.0);
        let attributes = [
            &Attributes::MAX_HEALTH,
            &Attributes::MAX_ABSORPTION,
            &Attributes::ARMOR,
        ];

        let packet = bedrock_attribute_update(&living, &attributes).ok_or("no packet")?;
        let health = &packet.attribute_list[0];
        assert_eq!(health.name, "minecraft:health");
        assert_eq!(health.current_value.to_bits(), 4.0f32.to_bits());
        assert_eq!(health.max_value.to_bits(), 10.0f32.to_bits());
        let absorption = &packet.attribute_list[1];
        assert_eq!(absorption.name, "minecraft:absorption");
        assert_eq!(absorption.current_value.to_bits(), 2.0f32.to_bits());
        // Armor is Java-only.
        assert_eq!(packet.attribute_list.len(), 2);

        let synced = bedrock_synced_attributes(&living, &attributes);
        assert_eq!(synced.len(), 2);
        assert_eq!(synced[0].current_value.to_bits(), 4.0f32.to_bits());

        // Health above a lowered max is sent capped at that max.
        living.health.store(30.0);
        let packet = bedrock_attribute_update(&living, &attributes).ok_or("no packet")?;
        assert_eq!(
            packet.attribute_list[0].current_value.to_bits(),
            10.0f32.to_bits()
        );
        assert!(living.absorption_synced.load(Ordering::Relaxed));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn plugins_can_cancel_and_change_every_attribute_action() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        server.plugin_manager.register_blocking(
            Arc::new(Listener(|event: &mut EntityAttributeChangeEvent| {
                match (event.action, event.cause) {
                    (
                        AttributeAction::AddModifier | AttributeAction::RemoveModifier,
                        AttributeCause::Mob(AttributeMobCause::Behavior),
                    ) => {
                        event.cancelled = true;
                    }
                    (AttributeAction::SetBase, AttributeCause::Command) => event.value = 7.0,
                    (AttributeAction::AddModifier, AttributeCause::Plugin) => event.value = 0.5,
                    _ => {}
                }
            })),
            EventPriority::Normal,
            None,
        );
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));
        let modifier = || Modifier {
            id: "test:boost".into(),
            amount: 0.1,
            operation: ModifierOperation::AddValue,
        };
        let speed = &Attributes::MOVEMENT_SPEED;

        assert!(!living.add_attribute_modifier(
            speed,
            modifier(),
            AttributeCause::Mob(AttributeMobCause::Behavior)
        ));
        assert!(living.get_attribute_modifier(speed, "test:boost").is_none());

        assert!(living.add_attribute_modifier(speed, modifier(), AttributeCause::Plugin));
        assert_eq!(
            living.get_attribute_modifier(speed, "test:boost"),
            Some((0.5, ModifierOperation::AddValue))
        );
        assert!(!living.remove_attribute_modifier(
            speed,
            "test:boost",
            AttributeCause::Mob(AttributeMobCause::Behavior)
        ));
        assert!(living.get_attribute_modifier(speed, "test:boost").is_some());
        assert!(living.remove_attribute_modifier(speed, "test:boost", AttributeCause::Plugin));
        assert!(living.get_attribute_modifier(speed, "test:boost").is_none());

        assert!(living.set_attribute_base(&Attributes::MAX_HEALTH, 20.0, AttributeCause::Command));
        assert_eq!(
            living.get_attribute_base(&Attributes::MAX_HEALTH).to_bits(),
            7.0f64.to_bits()
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn re_adding_the_same_modifier_does_not_resync() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));
        let speed = &Attributes::MOVEMENT_SPEED;
        let modifier = || Modifier {
            id: "test:boost".into(),
            amount: 0.1,
            operation: ModifierOperation::AddValue,
        };
        let synced = || {
            living
                .attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)[&speed.id]
                .synced
                .swap(false, Ordering::Relaxed)
        };
        assert!(living.add_attribute_modifier(speed, modifier(), AttributeCause::Plugin));
        assert!(synced());

        assert!(living.add_attribute_modifier(speed, modifier(), AttributeCause::Plugin));
        assert!(!synced());
        // Promoting it to permanent keeps the value, so it does not resync either.
        assert!(living.add_permanent_attribute_modifier(speed, modifier(), AttributeCause::Plugin));
        assert!(!synced());
        assert!(
            living
                .attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)[&speed.id]
                .permanent_modifiers
                .iter()
                .any(|id| id == "test:boost")
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn durability_changes_keep_equipment_modifiers_without_asking_again() -> TestResult {
        use pumpkin_data::item::Item;
        use std::sync::atomic::AtomicUsize;

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        server.plugin_manager.register_blocking(
            Arc::new(Listener(move |event: &mut EntityAttributeChangeEvent| {
                if event.cause == AttributeCause::Item(AttributeItemCause::Equipment) {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            })),
            EventPriority::Normal,
            None,
        );
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PLAYER,
        ));
        let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        let damage = &Attributes::ATTACK_DAMAGE;

        living.apply_and_send_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            sword.clone(),
        )]);
        let equipped = asked.load(Ordering::Relaxed);
        assert!(equipped > 0);
        let value = living.get_attribute_value(damage);

        sword.set_damage(10);
        living.apply_and_send_equipment_attribute_modifiers(&[(EquipmentSlot::MAIN_HAND, sword)]);
        assert_eq!(asked.load(Ordering::Relaxed), equipped);
        assert_eq!(
            living.get_attribute_value(damage).to_bits(),
            value.to_bits()
        );

        // Taking it off still removes them, each asked about once.
        living.apply_and_send_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            ItemStack::EMPTY.clone(),
        )]);
        assert_eq!(asked.load(Ordering::Relaxed), 2 * equipped);
        assert!(living.get_attribute_value(damage) < value);
        server.shutdown().await;
        Ok(())
    }
}
