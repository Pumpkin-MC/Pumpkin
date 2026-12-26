use crate::damage::DamageType;
use crate::data_component::DataComponent;
use crate::data_component_impl::{
    BlocksAttacksImpl, ConsumableImpl, CustomDataImpl, DamageImpl, DamageResistantImpl,
    DataComponentImpl, EnchantmentGlintOverrideImpl, EnchantmentsImpl, IDSet,
    MAX_ENCHANTMENT_LEVEL, MaxDamageImpl, MaxStackSizeImpl, Rarity, RarityImpl, SwingAnimationImpl,
    ToolImpl, UnbreakableImpl, UseCooldownImpl, get, get_mut, read_data,
};

use crate::item::Item;
use crate::recipes::RecipeResultStruct;
use crate::tag::Taggable;
use crate::{Block, Enchantment};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::GameMode;
use rand;
use std::borrow::Cow;
use std::cmp::{max, min};
use std::num::NonZero;
use std::sync::atomic::{AtomicU32, Ordering};

mod categories;

/// The outcome of a [`ItemStack::damage_item`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageResult {
    /// No damage was applied (zero/negative amount, not damageable, unbreakable,
    /// or Unbreaking negated every point).
    Untouched,
    /// Damage was applied and the item is still alive.
    Damaged,
    /// The item broke: one item was consumed from the stack (durability reset to 0),
    /// or the stack is now empty if it had only one item. Callers should always
    /// broadcast the break status — the client handles both cases correctly.
    Broken,
}

#[derive(Clone)]
pub struct ItemStack {
    pub item_count: u8,
    pub item: &'static Item,
    pub patch: Vec<(DataComponent, Option<Box<dyn DataComponentImpl>>)>,

    // unique ID for Bedrock network; don't serialize
    // Should always be a positive value for non-empty stacks
    pub uid: NonZero<i32>,
}

// impl Hash for ItemStack {
//     fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
//         self.item_count.hash(state);
//         self.item.id.hash(state);
//         self.patch.hash(state);
//     }
// }

/*
impl PartialEq for ItemStack {
    fn eq(&self, other: &Self) -> bool {
        self.item.id == other.item.id
    }
} */

pub struct ItemStackIdGenerator {
    counter: AtomicU32,
}

impl ItemStackIdGenerator {
    pub const fn new() -> Self {
        Self {
            counter: AtomicU32::new(1),
        }
    }

    pub fn next_id(&self) -> NonZero<i32> {
        // Wraps on overflow, which is what we want.
        let value = self.counter.fetch_add(1, Ordering::Relaxed);

        // Negative values are invalid; cycle through the positives
        let masked = value & 0x7FFFFFFF;

        if let Some(id) = NonZero::new(masked as i32) {
            id
        } else {
            // If we fetched 0 or 0x80000000, that's masked out as 0
            // Zero is invalid, so we just ask for the next ID to keep things simple/correct.
            self.next_id()
        }
    }
}

impl Default for ItemStackIdGenerator {
    fn default() -> Self {
        Self::new()
    }
}

/// Vanilla `ItemStack.CODEC` count range `1..=99`.
pub const MAX_NBT_COUNT: u8 = 99;

static ITEM_STACK_ID_GEN: ItemStackIdGenerator = ItemStackIdGenerator::new();

impl ItemStack {
    #[must_use]
    pub fn new(item_count: u8, item: &'static Item) -> Self {
        Self {
            item_count,
            item,
            patch: Vec::new(),

            uid: ITEM_STACK_ID_GEN.next_id(),
        }
    }

    #[must_use]
    pub fn new_with_component(
        item_count: u8,
        item: &'static Item,
        component: Vec<(DataComponent, Option<Box<dyn DataComponentImpl>>)>,
    ) -> Self {
        Self {
            item_count,
            item,
            patch: component,

            uid: ITEM_STACK_ID_GEN.next_id(),
        }
    }

    /// Ignore the Bedrock UID for this `ItemStack`.
    /// This constructor is intended for Java-only item stacks, where the network UID
    /// is not required.
    #[must_use]
    pub const fn static_new_java(item_count: u8, item: &'static Item) -> Self {
        Self {
            item_count,
            item,
            patch: Vec::new(),

            uid: match NonZero::new(1) {
                Some(v) => v,
                None => panic!("1 is non-zero"),
            },
        }
    }

    #[must_use]
    pub fn get_data_component<T: DataComponentImpl + 'static>(&self) -> Option<&T> {
        // Vanilla `ItemStack.getPrototype`/`getComponents`: empty stacks expose no components.
        if self.is_empty() {
            return None;
        }
        let to_get_id = &T::get_enum();
        for (id, component) in &self.patch {
            if id == to_get_id {
                return component
                    .as_ref()
                    .map(|component| get::<T>(component.as_ref()));
            }
        }
        for (id, component) in self.item.components {
            if id == to_get_id {
                return Some(get::<T>(*component));
            }
        }
        None
    }

    #[must_use]
    pub fn get_data_component_by_id(
        &self,
        to_get_id: DataComponent,
    ) -> Option<&dyn DataComponentImpl> {
        if self.is_empty() {
            return None;
        }
        for (id, component) in &self.patch {
            if *id == to_get_id {
                return component.as_deref();
            }
        }
        for (id, component) in self.item.components {
            if *id == to_get_id {
                return Some(*component);
            }
        }
        None
    }

    /// Vanilla `ItemStack.transmuteCopy(ItemLike, count)`: creates a new stack of `target_item`
    /// with `count`, preserving `self.patch` (all explicit component overrides and removals).
    #[must_use]
    pub fn transmute_copy(&self, target_item: &'static Item, count: u8) -> Self {
        if self.is_empty() {
            return Self::EMPTY.clone();
        }
        Self {
            item_count: count,
            item: target_item,
            patch: self.patch.clone(),
            uid: ITEM_STACK_ID_GEN.next_id(),
        }
    }
    #[must_use]
    pub fn get_data_component_mut<T: DataComponentImpl + 'static>(&mut self) -> Option<&mut T> {
        let to_get_id = T::get_enum();
        if let Some(index) = self.patch.iter().position(|(id, _)| *id == to_get_id) {
            return self.patch[index]
                .1
                .as_mut()
                .map(|component| get_mut::<T>(component.as_mut()));
        }

        // If not in patch, clone from item to patch and return mut
        let mut cloned = None;
        for (id, component) in self.item.components {
            if *id == to_get_id {
                cloned = Some((*id, Some(component.clone_dyn())));
                break;
            }
        }
        if let Some((id, component)) = cloned {
            self.patch.push((id, component));
            return self
                .patch
                .last_mut()?
                .1
                .as_mut()
                .map(|c| get_mut::<T>(c.as_mut()));
        }
        None
    }

    #[must_use]
    pub fn has_data_component(&self, to_get_id: DataComponent) -> bool {
        if self.is_empty() {
            return false;
        }
        for (id, component) in &self.patch {
            if *id == to_get_id {
                return component.is_some();
            }
        }
        for (id, _) in self.item.components {
            if *id == to_get_id {
                return true;
            }
        }
        false
    }

    #[must_use]
    pub fn has_enchantments(&self) -> bool {
        self.get_data_component::<EnchantmentsImpl>()
            .is_some_and(|e| !e.enchantment.is_empty())
    }

    /// Vanilla `ItemStack.hasFoil`.
    #[must_use]
    pub fn has_foil(&self) -> bool {
        self.get_data_component::<EnchantmentGlintOverrideImpl>()
            .map_or_else(
                || self.has_enchantments(),
                |override_glint| override_glint.glint,
            )
    }

    pub fn add_enchantment(&mut self, enchantment: &'static Enchantment, level: u16) {
        if let Some(enchantments) = self.get_data_component_mut::<EnchantmentsImpl>() {
            let mut new_vec = enchantments.enchantment.to_vec();
            new_vec.push((enchantment, level as i32));
            enchantments.enchantment = Cow::Owned(new_vec);
        } else {
            self.set_data_component(EnchantmentsImpl {
                enchantment: Cow::Owned(vec![(enchantment, level as i32)]),
            });
        }
    }

    pub fn set_lore(&mut self, lines: Vec<pumpkin_util::text::TextComponent>) {
        let lore = Some(Box::new(crate::data_component_impl::LoreImpl { lines }) as _);
        if let Some((_, component)) = self
            .patch
            .iter_mut()
            .find(|(id, _)| *id == DataComponent::Lore)
        {
            *component = lore;
        } else {
            self.patch.push((DataComponent::Lore, lore));
        }
    }

    pub fn set_data_component<T: DataComponentImpl + 'static>(&mut self, component: T) {
        let to_set_id = T::get_enum();
        if self
            .item
            .components
            .iter()
            .any(|(id, default_val)| *id == to_set_id && component.equal(*default_val))
        {
            self.patch.retain(|(id, _)| *id != to_set_id);
            return;
        }
        let boxed = Some(Box::new(component) as _);
        if let Some((_, c)) = self.patch.iter_mut().find(|(id, _)| *id == to_set_id) {
            *c = boxed;
        } else {
            self.patch.push((to_set_id, boxed));
        }
    }

    pub fn remove_data_component(&mut self, to_remove_id: DataComponent) {
        if let Some((_, c)) = self.patch.iter_mut().find(|(id, _)| *id == to_remove_id) {
            *c = None;
        } else {
            self.patch.push((to_remove_id, None));
        }
    }

    pub fn add_lore(&mut self, line: pumpkin_util::text::TextComponent) {
        let mut lines = self
            .get_data_component::<crate::data_component_impl::LoreImpl>()
            .map_or_else(Vec::new, |lore| lore.lines.clone());
        lines.push(line);
        self.set_lore(lines);
    }

    pub const EMPTY: &'static Self = &Self {
        item_count: 0,
        item: &Item::AIR,
        patch: Vec::new(),

        uid: NonZero::<i32>::MIN, // white lie - Bedrock `uid` is never sent if the stack is empty
    };

    #[must_use]
    pub fn split_off(&mut self, amount: u8) -> Self {
        let count = amount.min(self.item_count);
        let result = self.copy_with_count(count);
        self.decrement(count);
        result
    }

    #[must_use]
    pub fn get_max_stack_size(&self) -> u8 {
        self.get_data_component::<MaxStackSizeImpl>()
            .map_or(1, |value| value.size)
    }

    /// The stack returned to the crafting input after one item is consumed.
    #[must_use]
    pub fn crafting_remainder(&self) -> Option<Self> {
        self.item.crafting_remainder.map(|item| Self::new(1, item))
    }

    #[must_use]
    pub fn get_max_damage(&self) -> Option<i32> {
        self.get_data_component::<MaxDamageImpl>()
            .map(|value| value.max_damage)
    }

    #[must_use]
    pub fn get_use_cooldown(&self) -> Option<&UseCooldownImpl> {
        self.get_data_component::<UseCooldownImpl>()
    }

    #[must_use]
    pub fn get_damage(&self) -> i32 {
        self.get_data_component::<DamageImpl>()
            .map_or(0, |value| value.damage)
    }

    #[must_use]
    pub fn get_enchantment_level(&self, enchantment: &'static Enchantment) -> i32 {
        let Some(data) = self.get_data_component::<EnchantmentsImpl>() else {
            return 0;
        };
        for (enc, level) in data.enchantment.iter() {
            if *enc == enchantment {
                return *level;
            }
        }
        0
    }

    #[must_use]
    pub fn has_enchantment_tag(&self, tag: &'static crate::tag::Tag) -> bool {
        let Some(data) = self.get_data_component::<EnchantmentsImpl>() else {
            return false;
        };
        data.enchantment
            .iter()
            .any(|(enc, level)| *level > 0 && enc.has_tag(tag))
    }

    /// Vanilla `EnchantmentHelper.has(stack, EnchantmentEffectComponents.PREVENT_ARMOR_CHANGE)`.
    #[must_use]
    pub fn has_prevent_armor_change(&self) -> bool {
        let Some(data) = self.get_data_component::<EnchantmentsImpl>() else {
            return false;
        };
        data.enchantment
            .iter()
            .any(|(enc, level)| *level > 0 && enc.effects.prevent_armor_change)
    }

    #[must_use]
    pub fn is_unbreakable(&self) -> bool {
        self.get_data_component::<UnbreakableImpl>().is_some()
    }

    pub fn set_damage(&mut self, damage: i32) {
        let damage = damage.max(0);
        if damage == 0 {
            self.patch.retain(|(id, _)| *id != DataComponent::Damage);
            return;
        }

        for (id, component) in &mut self.patch {
            if *id == DataComponent::Damage {
                *component = Some(DamageImpl { damage }.to_dyn());
                return;
            }
        }

        self.patch
            .push((DataComponent::Damage, Some(DamageImpl { damage }.to_dyn())));
    }

    #[must_use]
    pub fn is_damageable(&self) -> bool {
        self.get_max_damage().unwrap_or(0) > 0
    }

    #[must_use]
    pub fn is_broken(&self) -> bool {
        self.is_damageable()
            && !self.is_unbreakable()
            && self.get_damage() >= self.get_max_damage().unwrap_or(0)
    }

    /// Vanilla `nextDamageWillBreak`
    #[must_use]
    pub fn next_damage_will_break(&self) -> bool {
        self.is_damageable()
            && !self.is_unbreakable()
            && self.get_damage() >= self.get_max_damage().unwrap_or(0) - 1
    }

    #[must_use]
    pub fn can_be_hurt_by(&self, damage_type: DamageType) -> bool {
        self.get_data_component::<DamageResistantImpl>()
            .is_none_or(|res| !res.types.contains(&damage_type))
    }

    pub fn repair_item(&mut self, amount: i32) -> i32 {
        if amount <= 0 {
            return 0;
        }
        let damage = self.get_damage();
        if damage <= 0 {
            return 0;
        }
        let repaired = amount.min(damage);
        self.set_damage(damage - repaired);
        repaired
    }

    /// Core logic: apply Unbreaking chance with precomputed armor category and level.
    /// Extracted for use in damage_item where these values are hoisted outside the loop.
    /// Private to prevent incorrect usage; only call through damage_item.
    fn should_apply_durability_damage_with(is_armor: bool, unbreaking_level: i32) -> bool {
        if unbreaking_level <= 0 {
            return true;
        }

        let mut damage = 1.0f32;
        Enchantment::UNBREAKING.modify_durability_damage(unbreaking_level, is_armor, &mut damage);
        damage > 0.0
    }

    fn compute_durability_damage_applied(&self, amount: i32) -> Option<(i32, i32)> {
        if amount <= 0 || !self.is_damageable() || self.is_unbreakable() {
            return None;
        }

        let max_damage = self.get_max_damage().unwrap_or(0);
        if max_damage <= 0 {
            return None;
        }

        // Hoist armor check and enchantment level outside loop to avoid repeated lookups.
        let is_armor = self.is_armor();
        let unbreaking_level = self.get_enchantment_level(&Enchantment::UNBREAKING);
        let mut applied = 0;
        // TODO: Short-circuit once applied >= (max_damage - current_damage) to avoid
        // iterating the full amount for high-damage hits on high-durability items.
        for _ in 0..amount {
            if Self::should_apply_durability_damage_with(is_armor, unbreaking_level) {
                applied += 1;
            }
        }

        (applied > 0).then_some((applied, max_damage))
    }

    /// Apply durability damage to this item and return the outcome.
    /// Callers must check the return value to handle break broadcasts and item stack updates.
    /// TODO: Restore `#[must_use]` once all callsites (esp. tool/mob block-hit/damage sites)
    /// implement proper `DamageResult::Broken` handling instead of suppressing with `let _ =`.
    /// Without this enforcement, the fix is incomplete vs vanilla break behavior.
    #[must_use]
    pub fn damage_item(&mut self, amount: i32) -> DamageResult {
        let Some((applied, max_damage)) = self.compute_durability_damage_applied(amount) else {
            return DamageResult::Untouched;
        };

        let new_damage = self.get_damage().saturating_add(applied);
        if new_damage >= max_damage {
            // Vanilla behavior: breaking consumes one item from the stack and resets
            // durability to 0. A single damage call never breaks more than one item,
            // regardless of the damage amount. This matches vanilla item stack behavior.
            if self.item_count > 1 {
                self.item_count = self.item_count.saturating_sub(1);
                self.set_damage(0);
            } else {
                *self = Self::EMPTY.clone();
            }
            return DamageResult::Broken;
        }

        self.set_damage(new_damage);
        DamageResult::Damaged
    }

    /// Vanilla `ItemStack.hurtWithoutBreaking`: applies durability damage after Unbreaking,
    /// clamping at `max_damage - 1` so the item never breaks from this call.
    #[must_use]
    pub fn damage_item_without_breaking(&mut self, amount: i32) -> DamageResult {
        let Some((applied, max_damage)) = self.compute_durability_damage_applied(amount) else {
            return DamageResult::Untouched;
        };

        let old_damage = self.get_damage();
        let new_damage = old_damage
            .saturating_add(applied)
            .min((max_damage - 1).max(0));
        if new_damage == old_damage {
            return DamageResult::Untouched;
        }
        self.set_damage(new_damage);
        DamageResult::Damaged
    }

    #[must_use]
    pub fn get_max_use_time(&self) -> i32 {
        if let Some(value) = self.get_data_component::<ConsumableImpl>() {
            return value.consume_ticks();
        }
        if self.get_data_component::<BlocksAttacksImpl>().is_some()
            || self
                .get_data_component::<crate::data_component_impl::KineticWeaponImpl>()
                .is_some()
        {
            return 72000;
        }
        if let Some(inst) = self.get_data_component::<crate::data_component_impl::InstrumentImpl>()
            && let Some(instrument) = crate::instrument::Instrument::from_name(&inst.instrument)
        {
            return i32::try_from(instrument.use_duration_ticks()).unwrap_or(i32::MAX);
        }
        0
    }

    #[must_use]
    pub const fn get_item(&self) -> &'static Item {
        if self.is_empty() {
            &Item::AIR
        } else {
            self.item
        }
    }

    #[must_use]
    pub fn is_stackable(&self) -> bool {
        self.get_max_stack_size() > 1 // TODO: && (!this.isDamageable() || !this.isDamaged());
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.item_count == 0 || self.item.id == Item::AIR.id
    }

    pub fn set_custom_name(&mut self, name: String) {
        use crate::data_component_impl::CustomNameImpl;
        let component = Some(
            CustomNameImpl {
                name: pumpkin_util::text::TextComponent::text(name),
            }
            .to_dyn(),
        );
        if let Some(pos) = self
            .patch
            .iter()
            .position(|(id, _)| *id == DataComponent::CustomName)
        {
            self.patch[pos].1 = component;
        } else {
            self.patch.push((DataComponent::CustomName, component));
        }
    }

    #[must_use]
    pub fn has_custom_name(&self) -> bool {
        self.get_data_component::<crate::data_component_impl::CustomNameImpl>()
            .is_some()
    }

    #[must_use]
    pub fn get_custom_name(&self) -> Option<&pumpkin_util::text::TextComponent> {
        self.get_data_component::<crate::data_component_impl::CustomNameImpl>()
            .map(|c| &c.name)
    }

    pub fn remove_custom_name(&mut self) {
        self.patch
            .retain(|(id, _)| *id != DataComponent::CustomName);
    }

    #[must_use]
    pub fn translated_name(&self) -> pumpkin_util::text::TextComponent {
        self.get_custom_name()
            .cloned()
            .or_else(|| self.named_player_head())
            .unwrap_or_else(|| self.item.translated_name())
    }

    #[allow(deprecated, reason = "pumpkin-data cannot depend on pumpkin-macros")]
    fn named_player_head(&self) -> Option<pumpkin_util::text::TextComponent> {
        use pumpkin_util::text::TextComponent;

        if self.item != &Item::PLAYER_HEAD {
            return None;
        }
        let profile = self.get_data_component::<crate::data_component_impl::ProfileImpl>()?;
        let key = crate::translation::java::BLOCK_MINECRAFT_PLAYER_HEAD_NAMED;
        Some(TextComponent::translate_cross(
            key,
            key,
            [TextComponent::text(profile.name.clone()?)],
        ))
    }

    #[must_use]
    pub fn get_hover_name(&self) -> String {
        if let Some(custom_name) =
            self.get_data_component::<crate::data_component_impl::CustomNameImpl>()
        {
            return custom_name.name.clone().get_text();
        }
        if let Some(name) = self.named_player_head() {
            return name.get_text();
        }
        if let Some(item_name) =
            self.get_data_component::<crate::data_component_impl::ItemNameImpl>()
        {
            return item_name.name.to_string();
        }
        self.item.registry_key.to_string()
    }

    #[must_use]
    pub fn get_repair_cost(&self) -> i32 {
        self.get_data_component::<crate::data_component_impl::RepairCostImpl>()
            .map_or(0, |value| value.cost)
    }

    pub fn set_repair_cost(&mut self, cost: i32) {
        if cost <= 0 {
            self.patch
                .retain(|(id, _)| *id != DataComponent::RepairCost);
            return;
        }
        self.set_data_component(crate::data_component_impl::RepairCostImpl { cost });
    }

    #[must_use]
    pub fn is_valid_repair_item(&self, repair_item: &ItemStack) -> bool {
        let repairable = self.get_data_component::<crate::data_component_impl::RepairableImpl>();
        repairable.is_some_and(|r| r.is_valid_repair_item(repair_item))
    }

    #[must_use]
    pub fn get_swing_animation(&self) -> SwingAnimationImpl {
        self.get_data_component::<SwingAnimationImpl>()
            .copied()
            .unwrap_or(SwingAnimationImpl::DEFAULT)
    }

    #[must_use]
    pub fn get_rarity(&self) -> Rarity {
        let base = self
            .get_data_component::<RarityImpl>()
            .map_or(Rarity::Common, |r| r.rarity);
        if !self.has_enchantments() {
            return base;
        }
        match base {
            Rarity::Common | Rarity::Uncommon => Rarity::Rare,
            Rarity::Rare => Rarity::Epic,
            Rarity::Epic => Rarity::Epic,
        }
    }

    #[must_use]
    pub fn custom_data_compound(&self) -> Option<&NbtCompound> {
        self.get_data_component::<CustomDataImpl>()
            .map(|custom_data| &custom_data.data)
    }

    pub fn set_custom_data(&mut self, namespace: &str, key: &str, value: NbtTag) {
        let mut custom_data = self
            .get_data_component::<CustomDataImpl>()
            .map_or_else(NbtCompound::new, |custom_data| custom_data.data.clone());

        let mut namespace_data = custom_data
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        custom_data
            .child_tags
            .insert(namespace.into(), NbtTag::Compound(namespace_data));

        self.set_custom_data_component(custom_data);
    }

    fn set_custom_data_component(&mut self, custom_data: NbtCompound) {
        let component = Some(CustomDataImpl { data: custom_data }.to_dyn());
        if let Some((_, data)) = self
            .patch
            .iter_mut()
            .find(|(id, _)| *id == DataComponent::CustomData)
        {
            *data = component;
        } else {
            self.patch.push((DataComponent::CustomData, component));
        }
    }

    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<NbtTag> {
        self.custom_data_compound()?
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_custom_data(&mut self, namespace: &str, key: &str) {
        let Some(mut custom_data) = self
            .get_data_component::<CustomDataImpl>()
            .map(|custom_data| custom_data.data.clone())
        else {
            return;
        };

        let Some(NbtTag::Compound(mut namespace_data)) = custom_data.child_tags.remove(namespace)
        else {
            return;
        };

        namespace_data.child_tags.remove(key);
        if !namespace_data.is_empty() {
            custom_data
                .child_tags
                .insert(namespace.into(), NbtTag::Compound(namespace_data));
        }

        if custom_data.is_empty() {
            self.patch
                .retain(|(id, _)| *id != DataComponent::CustomData);
        } else {
            self.set_custom_data_component(custom_data);
        }
    }

    #[must_use]
    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.get_custom_data(namespace, key).is_some()
    }

    #[must_use]
    pub fn split(&mut self, amount: u8) -> Self {
        let min = amount.min(self.item_count);
        let stack = self.copy_with_count(min);
        self.decrement(min);
        stack
    }

    #[must_use]
    pub fn split_unless_creative(&mut self, gamemode: GameMode, amount: u8) -> Self {
        let min = amount.min(self.item_count);
        let stack = self.copy_with_count(min);
        if gamemode != GameMode::Creative {
            self.decrement(min);
        }
        stack
    }

    #[must_use]
    pub fn copy_with_count(&self, count: u8) -> Self {
        let mut stack = self.clone();
        stack.uid = ITEM_STACK_ID_GEN.next_id();
        stack.item_count = count;
        stack
    }

    pub const fn set_count(&mut self, count: u8) {
        self.item_count = count;
    }

    pub fn decrement_unless_creative(&mut self, gamemode: GameMode, amount: u8) {
        if gamemode != GameMode::Creative {
            self.item_count = self.item_count.saturating_sub(amount);
            if self.item_count == 0 {
                self.clear();
            }
        }
    }

    pub const fn decrement(&mut self, amount: u8) {
        self.item_count = self.item_count.saturating_sub(amount);
    }

    pub const fn increment(&mut self, amount: u8) {
        self.item_count = self.item_count.saturating_add(amount);
    }

    /// Completely resets the stack to air
    pub fn clear(&mut self) {
        *self = Self::EMPTY.clone();
    }

    pub fn enchant(&mut self, enchantment: &'static Enchantment, level: i32) {
        if level <= 0 {
            return;
        }
        let level = min(level, MAX_ENCHANTMENT_LEVEL);
        if let Some(data) = self.get_data_component_mut::<EnchantmentsImpl>() {
            for (enc, old_level) in data.enchantment.to_mut() {
                if *enc == enchantment {
                    *old_level = max(*old_level, level);
                    return;
                }
            }
            data.enchantment.to_mut().push((enchantment, level));
        } else {
            self.set_data_component(EnchantmentsImpl {
                enchantment: Cow::Owned(vec![(enchantment, level)]),
            });
        }
    }

    /// Vanilla `ItemStack.isSameItemSameComponents`: an empty stack reads as air, whatever id is left on it.
    #[must_use]
    pub fn are_items_and_components_equal(&self, other: &Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return self.is_empty() && other.is_empty();
        }
        if self.item != other.item {
            return false;
        }

        if self.patch.len() != other.patch.len() {
            return false;
        }

        for (id, data) in &self.patch {
            let mut not_found = true;
            'out: for (other_id, other_data) in &other.patch {
                if id == other_id {
                    if let (Some(data), Some(other_data)) = (data, other_data) {
                        if !data.equal(other_data.as_ref()) {
                            return false;
                        }
                        not_found = false;
                        break 'out;
                    } else if data.is_none() && other_data.is_none() {
                        not_found = false;
                        break 'out;
                    }
                    return false;
                }
            }
            if not_found {
                return false;
            }
        }

        true
    }

    #[must_use]
    pub fn are_equal(&self, other: &Self) -> bool {
        self.item_count == other.item_count && self.are_items_and_components_equal(other)
    }

    /// Determines the mining speed for a block based on tool rules.
    /// Direct matches return immediately, tagged blocks are checked separately.
    /// If no match is found, returns the tool's default mining speed or `1.0`.
    #[must_use]
    pub fn get_speed(&self, block: &'static Block) -> f32 {
        // No tool? Use default speed
        if let Some(tool) = self.get_data_component::<ToolImpl>() {
            for rule in tool.rules.iter() {
                // Skip if speed is not set
                let Some(speed) = rule.speed else {
                    continue;
                };
                match &rule.blocks {
                    IDSet::Tag(tag) => {
                        if block.is_tagged_with(tag).unwrap_or(false) {
                            return speed;
                        }
                    }
                    IDSet::IDs(blocks) => {
                        if blocks.contains(&block) {
                            return speed;
                        }
                    }
                }
            }
            tool.default_mining_speed
        } else {
            1.0
        }
    }

    /// Determines if a tool is valid for block drops based on tool rules.
    /// Direct matches return immediately, while tagged blocks are checked separately.
    #[must_use]
    pub fn is_correct_for_drops(&self, block: &'static Block) -> bool {
        if let Some(tool) = self.get_data_component::<ToolImpl>() {
            for rule in tool.rules.iter() {
                // Skip if speed is not set
                let Some(correct) = rule.correct_for_drops else {
                    continue;
                };
                match &rule.blocks {
                    IDSet::Tag(tag) => {
                        if block.is_tagged_with(tag).unwrap_or(false) {
                            return correct;
                        }
                    }
                    IDSet::IDs(blocks) => {
                        if blocks.contains(&block) {
                            return correct;
                        }
                    }
                }
            }
        }
        false
    }

    /// Vanilla `ItemStack.CODEC`. `None` for an empty stack or a count outside `1..=99`.
    #[must_use]
    pub fn to_nbt(&self) -> Option<NbtCompound> {
        if self.is_empty() {
            return None;
        }
        if self.item_count > MAX_NBT_COUNT {
            // Vanilla: encode error logged, stack not saved.
            tracing::error!(
                "Not saving {} x{}: count outside 1..={MAX_NBT_COUNT}",
                self.item.registry_key,
                self.item_count
            );
            return None;
        }
        let mut compound = NbtCompound::new();
        compound.put_string("id", format!("minecraft:{}", self.item.registry_key));
        compound.put_int("count", i32::from(self.item_count));

        let mut tag = NbtCompound::new();
        for (id, data) in &self.patch {
            if !id.is_persistent() {
                continue;
            }
            if let Some(data) = data {
                tag.put(id.to_name(), data.write_data());
            } else {
                let name = '!'.to_string() + id.to_name();
                tag.put(name.as_str(), NbtCompound::new());
            }
        }
        compound.put_compound("components", tag);
        Some(compound)
    }

    #[must_use]
    pub fn read_item_stack(compound: &NbtCompound) -> Option<Self> {
        // Get ID, which is a string like "minecraft:diamond_sword"
        let full_id = compound.get_string("id")?;

        // Remove the "minecraft:" prefix if present
        let registry_key = full_id.strip_prefix("minecraft:").unwrap_or(full_id);

        // Try to get item by registry key
        let item = Item::from_registry_key(registry_key)?;

        // Vanilla `ItemStack.CODEC`: `count` defaults to 1 and must be within 1..=99.
        let count = u8::try_from(compound.get_numeric_int("count").unwrap_or(1))
            .ok()
            .filter(|count| (1..=MAX_NBT_COUNT).contains(count))?;

        // Create the item stack
        let mut item_stack = Self::new(count, item);

        // Process any additional data in the components compound
        if let Some(tag) = compound.get_compound("components") {
            for (name, data) in &tag.child_tags {
                if let Some(name) = name.strip_prefix("!") {
                    let id = DataComponent::try_from_name(name)?;
                    if id.is_persistent() {
                        item_stack.patch.push((id, None));
                    }
                } else {
                    let id = DataComponent::try_from_name(name)?;
                    if id.is_persistent() {
                        item_stack.patch.push((id, Some(read_data(id, data)?)));
                    }
                }
            }
        }

        Some(item_stack)
    }

    /// Encodes a non-empty stack as vanilla `ItemStackTemplate.MAP_CODEC`.
    #[must_use]
    pub fn write_item_stack_template(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put_string("id", format!("minecraft:{}", self.item.registry_key));
        if self.item_count != 1 {
            compound.put_int("count", i32::from(self.item_count));
        }

        let mut tag = NbtCompound::new();
        for (id, data) in &self.patch {
            if !id.is_persistent() {
                continue;
            }
            if let Some(data) = data {
                tag.put(id.to_name(), data.write_data());
            } else {
                let name = '!'.to_string() + id.to_name();
                tag.put(name.as_str(), NbtCompound::new());
            }
        }
        if !tag.child_tags.is_empty() {
            compound.put_compound("components", tag);
        }

        NbtTag::Compound(compound)
    }

    /// Decodes a non-empty stack from vanilla `ItemStackTemplate.CODEC` (compound or item string).
    #[must_use]
    pub fn read_item_stack_template(tag: &NbtTag) -> Option<Self> {
        match tag {
            NbtTag::String(full_id) => {
                let registry_key = full_id.strip_prefix("minecraft:").unwrap_or(full_id);
                let item = Item::from_registry_key(registry_key)?;
                if item == &Item::AIR {
                    return None;
                }
                Some(Self::new(1, item))
            }
            NbtTag::Compound(compound) => {
                let stack = Self::read_item_stack(compound)?;
                if stack.is_empty() || stack.item_count > 99 {
                    return None;
                }
                Some(stack)
            }
            _ => None,
        }
    }
}

impl From<&RecipeResultStruct> for ItemStack {
    fn from(value: &RecipeResultStruct) -> Self {
        Self::new(
            value.count,
            Item::from_registry_key(value.id.strip_prefix("minecraft:").unwrap_or(value.id))
                .unwrap_or(&Item::AIR),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_component::DataComponent;
    use crate::data_component_impl::{
        CustomDataImpl, CustomNameImpl, DataComponentImpl, EnchantmentsImpl, ItemNameImpl,
        LoreImpl, MapDecorationsImpl, UnbreakableImpl,
    };
    use pumpkin_nbt::Nbt;
    use pumpkin_nbt::deserializer::NbtReadHelperJava;
    use std::io::Cursor;

    /// Helper: creates a fresh Iron Sword (max_damage 250, damage 0).
    fn iron_sword() -> ItemStack {
        ItemStack::new(1, &Item::IRON_SWORD)
    }

    fn stack_nbt(count: Option<NbtTag>) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", "minecraft:stone".to_string());
        if let Some(count) = count {
            nbt.put("count", count);
        }
        nbt
    }

    /// Vanilla `ItemStack.CODEC`: `/summon item ~ ~ ~ {Item:{id:"stone"}}` is one stone.
    #[test]
    fn missing_count_reads_as_one() {
        let stack = ItemStack::read_item_stack(&stack_nbt(None));
        assert_eq!(stack.map(|stack| stack.item_count), Some(1));
    }

    #[test]
    fn count_accepts_any_numeric_tag() {
        let stack = ItemStack::read_item_stack(&stack_nbt(Some(NbtTag::Byte(5))));
        assert_eq!(stack.map(|stack| stack.item_count), Some(5));
    }

    #[test]
    fn count_outside_one_to_ninety_nine_is_rejected() {
        for count in [0, 100, 300, -1] {
            assert!(
                ItemStack::read_item_stack(&stack_nbt(Some(NbtTag::Int(count)))).is_none(),
                "count {count} was accepted"
            );
        }
    }

    #[test]
    fn count_outside_one_to_ninety_nine_is_not_saved() {
        assert!(ItemStack::new(100, &Item::STONE).to_nbt().is_none());
        assert!(ItemStack::new(0, &Item::STONE).to_nbt().is_none());
        assert!(ItemStack::EMPTY.to_nbt().is_none());
        let nbt = ItemStack::new(99, &Item::STONE).to_nbt().expect("99 saves");
        assert_eq!(
            ItemStack::read_item_stack(&nbt).map(|stack| stack.item_count),
            Some(99)
        );
    }

    #[test]
    fn items_with_different_components_are_not_equal_in_either_direction() {
        let plain = ItemStack::new(1, &Item::COAL);

        let mut customized = ItemStack::new(1, &Item::COAL);
        customized
            .patch
            .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));

        assert!(!plain.are_items_and_components_equal(&customized));
        assert!(!customized.are_items_and_components_equal(&plain));
        assert!(customized.are_items_and_components_equal(&customized.clone()));
    }

    /// A stack shrunk to 0 keeps its id, vanilla still reads it as air.
    #[test]
    fn empty_stack_with_a_leftover_id_is_air() {
        let mut used_up = ItemStack::new(1, &Item::COAL);
        used_up.decrement(1);
        let coal = ItemStack::new(1, &Item::COAL);

        assert!(!used_up.are_items_and_components_equal(&coal));
        assert!(!coal.are_items_and_components_equal(&used_up));
        assert!(used_up.are_items_and_components_equal(ItemStack::EMPTY));
    }

    /// Vanilla `ItemStack.getComponents()` is empty for an empty stack, whatever id is left on it.
    #[test]
    fn consumed_stack_exposes_no_components() {
        let mut seeds = ItemStack::new(1, &Item::WHEAT_SEEDS);
        assert!(
            seeds
                .get_data_component::<crate::data_component_impl::CompostableImpl>()
                .is_some()
        );
        seeds.decrement(1);
        assert!(seeds.is_empty());
        assert!(
            seeds
                .get_data_component::<crate::data_component_impl::CompostableImpl>()
                .is_none()
        );
        assert!(!seeds.has_data_component(DataComponent::Compostable));
    }

    #[test]
    fn custom_data_sets_and_reads_typed_values() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack.set_custom_data(
            "test_plugin",
            "payload",
            NbtTag::ByteArray(vec![0, 1, 127, -128, -1].into()),
        );

        assert_eq!(
            stack.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(1))
        );
        assert_eq!(
            stack.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert_eq!(
            stack.get_custom_data("test_plugin", "payload"),
            Some(NbtTag::ByteArray(vec![0, 1, 127, -128, -1].into()))
        );
        assert!(stack.has_custom_data("test_plugin", "marker"));
    }

    #[test]
    fn custom_data_sets_and_reads_full_nbt_tags() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        let mut compound = NbtCompound::new();
        compound.child_tags.insert("byte".into(), NbtTag::Byte(1));
        compound.child_tags.insert("short".into(), NbtTag::Short(2));
        compound.child_tags.insert("int".into(), NbtTag::Int(3));
        compound.child_tags.insert("long".into(), NbtTag::Long(4));
        compound
            .child_tags
            .insert("float".into(), NbtTag::Float(5.0));
        compound
            .child_tags
            .insert("double".into(), NbtTag::Double(6.0));
        compound
            .child_tags
            .insert("string".into(), NbtTag::String("value".into()));
        compound.child_tags.insert(
            "list".into(),
            NbtTag::List(vec![NbtTag::Int(1), NbtTag::Int(2)]),
        );
        compound
            .child_tags
            .insert("byte_array".into(), NbtTag::ByteArray(vec![1, 2].into()));
        compound
            .child_tags
            .insert("int_array".into(), NbtTag::IntArray(vec![3, 4]));
        compound
            .child_tags
            .insert("long_array".into(), NbtTag::LongArray(vec![5, 6]));

        let tag = NbtTag::Compound(compound);
        stack.set_custom_data("test_plugin", "full", tag.clone());

        assert_eq!(stack.get_custom_data("test_plugin", "full"), Some(tag));
    }

    #[test]
    fn custom_data_preserves_sibling_namespaces_and_keys() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack.set_custom_data("other_plugin", "flag", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(0));

        assert_eq!(
            stack.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(0))
        );
        assert_eq!(
            stack.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert_eq!(
            stack.get_custom_data("other_plugin", "flag"),
            Some(NbtTag::Byte(1))
        );
    }

    #[test]
    fn remove_custom_data_removes_only_target_key_and_cleans_empty_component() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack.set_custom_data("other_plugin", "flag", NbtTag::Byte(1));

        stack.remove_custom_data("test_plugin", "marker");
        assert!(!stack.has_custom_data("test_plugin", "marker"));
        assert_eq!(
            stack.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert_eq!(
            stack.get_custom_data("other_plugin", "flag"),
            Some(NbtTag::Byte(1))
        );
        assert!(stack.get_data_component::<CustomDataImpl>().is_some());

        stack.remove_custom_data("test_plugin", "mode");
        stack.remove_custom_data("other_plugin", "flag");
        assert!(stack.get_data_component::<CustomDataImpl>().is_none());
    }

    #[test]
    fn custom_data_preserves_other_item_components() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        stack.patch.push((
            DataComponent::CustomName,
            Some(
                CustomNameImpl {
                    name: pumpkin_util::text::TextComponent::text("Marked Item"),
                }
                .to_dyn(),
            ),
        ));
        stack
            .patch
            .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.remove_custom_data("test_plugin", "missing");

        assert!(stack.get_data_component::<CustomNameImpl>().is_some());
        assert!(stack.get_data_component::<UnbreakableImpl>().is_some());
        assert_eq!(
            stack.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(1))
        );
    }

    #[test]
    fn lore_can_be_set_and_appended() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        stack.set_lore(vec![pumpkin_util::text::TextComponent::text("First line")]);
        stack.add_lore(pumpkin_util::text::TextComponent::text("Second line"));

        let lore = stack
            .get_data_component::<LoreImpl>()
            .expect("lore component should be present");
        assert_eq!(lore.lines.len(), 2);
        assert_eq!(lore.lines[0].clone().get_text(), "First line");
        assert_eq!(lore.lines[1].clone().get_text(), "Second line");
    }

    #[test]
    fn custom_data_survives_item_stack_nbt_roundtrip() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack
            .patch
            .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));

        let compound = stack.to_nbt().expect("stack saves");
        let decoded = ItemStack::read_item_stack(&compound).expect("stack should decode");

        assert_eq!(
            decoded.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(1))
        );
        assert_eq!(
            decoded.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert!(decoded.get_data_component::<UnbreakableImpl>().is_some());
    }

    #[test]
    fn translated_item_name_survives_item_stack_nbt_roundtrip() {
        let mut stack = ItemStack::new(1, &Item::FILLED_MAP);
        stack.patch.push((
            DataComponent::ItemName,
            Some(
                ItemNameImpl {
                    name: Cow::Borrowed("filled_map.mansion"),
                }
                .to_dyn(),
            ),
        ));

        let compound = stack.to_nbt().expect("stack saves");
        let decoded = ItemStack::read_item_stack(&compound).expect("stack should decode");

        assert_eq!(
            decoded
                .get_data_component::<ItemNameImpl>()
                .expect("item name should decode")
                .name,
            "filled_map.mansion"
        );
    }

    #[test]
    fn map_decorations_survives_item_stack_nbt_roundtrip() {
        let mut stack = ItemStack::new(1, &Item::FILLED_MAP);
        stack.patch.push((
            DataComponent::MapDecorations,
            Some(MapDecorationsImpl.to_dyn()),
        ));

        let compound = stack.to_nbt().expect("stack saves");
        let bytes = Nbt::new(String::new(), compound).write();
        let mut reader = NbtReadHelperJava::new(Cursor::new(bytes.as_ref()));
        let decoded = Nbt::read(&mut reader).expect("written item stack should re-read");
        let components = decoded
            .root_tag
            .get_compound("components")
            .expect("components compound should survive");

        assert!(matches!(
            components.get("minecraft:map_decorations"),
            Some(NbtTag::Compound(_))
        ));
    }

    // ── damage_item ───────────────────────────────────────────────

    #[test]
    fn damage_zero_amount_is_noop() {
        let mut stack = iron_sword();
        assert_eq!(stack.damage_item(0), DamageResult::Untouched);
        assert_eq!(stack.get_damage(), 0);
    }

    #[test]
    fn damage_negative_amount_is_noop() {
        let cases: &[i32] = &[-1, -5, -10, -100];
        for &amount in cases {
            let mut stack = iron_sword();
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Untouched,
                "expected no damage for amount={amount}"
            );
            assert_eq!(stack.get_damage(), 0, "damage mismatch for amount={amount}");
        }
    }

    #[test]
    fn damage_non_damageable_item_is_noop() {
        // AIR has no MaxDamage component.
        let mut stack = ItemStack::new(1, &Item::AIR);
        assert_eq!(stack.damage_item(1), DamageResult::Untouched);
    }

    #[test]
    fn damage_unbreakable_item_is_noop() {
        let cases: &[i32] = &[1, 5, 10, 100, 250];
        for &amount in cases {
            let mut stack = iron_sword();
            stack
                .patch
                .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Untouched,
                "expected no damage for unbreakable item, amount={amount}"
            );
            assert_eq!(
                stack.get_damage(),
                0,
                "damage mismatch for unbreakable item, amount={amount}"
            );
        }
    }

    #[test]
    fn damage_increases_damage_value() {
        // Without Unbreaking, every point of damage is applied.
        // Each sub-array is (amount, expected_damage); each case gets a fresh iron_sword.
        let cases: &[(i32, i32)] = &[(1, 1), (5, 5), (10, 10), (100, 100), (249, 249)];
        for &(amount, expected) in cases {
            let mut stack = iron_sword();
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Damaged,
                "expected damage_item to return Damaged for amount={amount}"
            );
            assert_eq!(
                stack.get_damage(),
                expected,
                "damage mismatch for amount={amount}"
            );
        }
    }

    #[test]
    fn damage_accumulates() {
        // Each entry: (first_amount, second_amount, expected_total)
        let cases: &[(i32, i32, i32)] = &[(100, 50, 150), (10, 20, 30), (1, 1, 2), (50, 100, 150)];
        for &(first, second, expected) in cases {
            let mut stack = iron_sword();
            let _ = stack.damage_item(first);
            let _ = stack.damage_item(second);
            assert_eq!(
                stack.get_damage(),
                expected,
                "accumulated damage mismatch for first={first}, second={second}"
            );
        }
    }

    #[test]
    fn damage_breaks_item_when_exceeding_max() {
        // Iron Sword max_damage = 250; any amount >= 250 should destroy it.
        let cases: &[i32] = &[250, 260, 300, 1000];
        for &amount in cases {
            let mut stack = iron_sword();
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Broken,
                "expected item to break for amount={amount}"
            );
            assert!(
                stack.is_empty(),
                "item should be destroyed for amount={amount}"
            );
        }
    }

    #[test]
    fn damage_item_changes_component_equality() {
        let mut stack = iron_sword();
        let original = stack.clone();
        assert_eq!(stack.damage_item(1), DamageResult::Damaged);
        assert!(
            !stack.are_equal(&original),
            "durability patch must differ so inventory sync sends SET_SLOT"
        );
        assert_eq!(stack.get_damage(), 1);
    }

    #[test]
    fn damage_breaks_single_item_to_empty() {
        let mut stack = iron_sword();
        let _ = stack.damage_item(300);
        assert!(stack.is_empty());
        assert_eq!(stack.item_count, 0);
    }

    // ── repair_item ──────────────────────────────────────────────────

    #[test]
    fn repair_zero_amount_is_noop() {
        let initial_damages: &[i32] = &[1, 5, 10, 100, 249];
        for &initial in initial_damages {
            let mut stack = iron_sword();
            stack.set_damage(initial);
            assert_eq!(
                stack.repair_item(0),
                0,
                "repair(0) should return 0 for initial={initial}"
            );
            assert_eq!(
                stack.get_damage(),
                initial,
                "damage should be unchanged for initial={initial}"
            );
        }
    }

    #[test]
    fn repair_negative_amount_is_noop() {
        let cases: &[i32] = &[-1, -5, -10, -100];
        for &amount in cases {
            let mut stack = iron_sword();
            stack.set_damage(10);
            assert_eq!(
                stack.repair_item(amount),
                0,
                "repair({amount}) should return 0"
            );
            assert_eq!(
                stack.get_damage(),
                10,
                "damage should be unchanged for repair({amount})"
            );
        }
    }

    #[test]
    fn repair_undamaged_item_is_noop() {
        let amounts: &[i32] = &[1, 5, 10, 100];
        for &amount in amounts {
            let mut stack = iron_sword();
            assert_eq!(
                stack.repair_item(amount),
                0,
                "repair({amount}) on undamaged item should return 0"
            );
            assert_eq!(
                stack.get_damage(),
                0,
                "undamaged item should remain at 0 after repair({amount})"
            );
        }
    }

    #[test]
    fn repair_partial() {
        // Each entry: (initial_damage, repair_amount, expected_repaired, expected_remaining)
        let cases: &[(i32, i32, i32, i32)] = &[
            (20, 8, 8, 12),
            (50, 25, 25, 25),
            (100, 30, 30, 70),
            (249, 1, 1, 248),
        ];
        for &(initial, repair, exp_repaired, exp_remaining) in cases {
            let mut stack = iron_sword();
            stack.set_damage(initial);
            let repaired = stack.repair_item(repair);
            assert_eq!(
                repaired, exp_repaired,
                "repaired amount mismatch for initial={initial}, repair={repair}"
            );
            assert_eq!(
                stack.get_damage(),
                exp_remaining,
                "remaining damage mismatch for initial={initial}, repair={repair}"
            );
        }
    }

    #[test]
    fn repair_capped_at_current_damage() {
        // Each entry: (initial_damage, repair_amount); repair exceeds damage, so repaired == initial.
        let cases: &[(i32, i32)] = &[(5, 6), (5, 100), (10, 11), (100, 200)];
        for &(initial, repair) in cases {
            let mut stack = iron_sword();
            stack.set_damage(initial);
            let repaired = stack.repair_item(repair);
            assert_eq!(
                repaired, initial,
                "repaired amount mismatch for initial={initial}, repair={repair}"
            );
            assert_eq!(
                stack.get_damage(),
                0,
                "damage should be 0 after over-repair for initial={initial}"
            );
        }
    }

    #[test]
    fn repair_fully_clears_damage_component() {
        let mut stack = iron_sword();
        stack.set_damage(10);
        stack.repair_item(10);
        assert_eq!(stack.get_damage(), 0);
        // set_damage(0) removes the Damage patch entry.
        assert!(
            !stack
                .patch
                .iter()
                .any(|(id, _)| *id == DataComponent::Damage)
        );
    }

    // ── stacked item breaking ────────────────────────────────────────

    #[test]
    fn damage_stacked_item_breaks_one_and_resets_durability() {
        // Two Iron Swords (max_damage 250) at damage 249 — one hit away from breaking.
        // Without Unbreaking the damage roll is always applied, so this is deterministic.
        let mut stack = ItemStack::new(2, &Item::IRON_SWORD);
        stack.set_damage(249);

        let result = stack.damage_item(1);

        assert_eq!(
            result,
            DamageResult::Broken,
            "stacked item at max damage should return Broken"
        );
        assert_eq!(stack.item_count, 1, "stack count should drop from 2 to 1");
        assert_eq!(
            stack.get_damage(),
            0,
            "remaining sword's durability should reset to 0 after breaking"
        );
        assert!(
            !stack.is_empty(),
            "one sword should still remain in the stack"
        );
    }

    // ── weapon category predicates ───────────────────────────────────

    /// 2-durability combat weapons (axes/pickaxes/shovels/hoes) must match their category predicate.
    #[test]
    fn weapon_categories_identify_2_cost_items() {
        // Items that should have is_axe / is_pickaxe / is_shovel / is_hoe = true.
        let axes: &[&Item] = &[
            &Item::WOODEN_AXE,
            &Item::STONE_AXE,
            &Item::IRON_AXE,
            &Item::GOLDEN_AXE,
            &Item::DIAMOND_AXE,
            &Item::NETHERITE_AXE,
        ];
        let pickaxes: &[&Item] = &[
            &Item::WOODEN_PICKAXE,
            &Item::STONE_PICKAXE,
            &Item::IRON_PICKAXE,
            &Item::GOLDEN_PICKAXE,
            &Item::DIAMOND_PICKAXE,
            &Item::NETHERITE_PICKAXE,
        ];
        let shovels: &[&Item] = &[
            &Item::WOODEN_SHOVEL,
            &Item::STONE_SHOVEL,
            &Item::IRON_SHOVEL,
            &Item::GOLDEN_SHOVEL,
            &Item::DIAMOND_SHOVEL,
            &Item::NETHERITE_SHOVEL,
        ];
        let hoes: &[&Item] = &[
            &Item::WOODEN_HOE,
            &Item::STONE_HOE,
            &Item::IRON_HOE,
            &Item::GOLDEN_HOE,
            &Item::DIAMOND_HOE,
            &Item::NETHERITE_HOE,
        ];

        for item in axes {
            let stack = ItemStack::new(1, item);
            assert!(stack.is_axe(), "{} should be an axe", item.registry_key);
            assert!(
                !stack.is_sword(),
                "{} should not be a sword",
                item.registry_key
            );
        }
        for item in pickaxes {
            let stack = ItemStack::new(1, item);
            assert!(
                stack.is_pickaxe(),
                "{} should be a pickaxe",
                item.registry_key
            );
        }
        for item in shovels {
            let stack = ItemStack::new(1, item);
            assert!(
                stack.is_shovel(),
                "{} should be a shovel",
                item.registry_key
            );
        }
        for item in hoes {
            let stack = ItemStack::new(1, item);
            assert!(stack.is_hoe(), "{} should be a hoe", item.registry_key);
        }

        // Swords should cost 1, so they must NOT match any 2-cost predicate.
        let swords: &[&Item] = &[
            &Item::IRON_SWORD,
            &Item::DIAMOND_SWORD,
            &Item::NETHERITE_SWORD,
        ];
        for item in swords {
            let stack = ItemStack::new(1, item);
            assert!(stack.is_sword(), "{} should be a sword", item.registry_key);
            assert!(
                !stack.is_axe(),
                "{} should not be an axe",
                item.registry_key
            );
            assert!(
                !stack.is_pickaxe(),
                "{} should not be a pickaxe",
                item.registry_key
            );
        }
    }

    // ── Unbreaking (statistical) ─────────────────────────────────────

    /// Helper: iron sword with Unbreaking at `level`.
    fn with_unbreaking(item: &'static Item, level: i32) -> ItemStack {
        let mut s = ItemStack::new(1, item);
        s.patch.push((
            DataComponent::Enchantments,
            Some(
                EnchantmentsImpl {
                    enchantment: std::borrow::Cow::Owned(vec![(&Enchantment::UNBREAKING, level)]),
                }
                .to_dyn(),
            ),
        ));
        s
    }

    /// Unbreaking III tool: 25% apply probability. 4 000 trials, expect ~1 000 hits (window 865–1135).
    /// ±5σ confidence window ensures regressions are caught; CI-safe and statistically meaningful.
    /// Note: uses thread-local rand::random().
    /// Could be made fully deterministic by refactoring should_apply_durability_damage_with to accept RNG parameter.
    #[test]
    fn unbreaking_iii_tool_applies_roughly_25_percent_of_hits() {
        let mut stack = with_unbreaking(&Item::NETHERITE_PICKAXE, 3);
        let mut applied: u32 = 0;
        for _ in 0..4_000 {
            if stack.damage_item(1) != DamageResult::Untouched {
                applied += 1;
            }
        }
        assert!(
            (865..=1_135).contains(&applied),
            "Unbreaking III tool: expected ~1 000 applications in 4 000 trials, got {applied}"
        );
    }

    /// Unbreaking III armor: 70% apply probability. 500 trials, expect ~350 hits (window 300–400).
    /// See tool test notes on thread-local RNG; refactor would allow full determinism via seeded RNG parameter.
    #[test]
    fn unbreaking_iii_armor_applies_roughly_70_percent_of_hits() {
        let mut stack = with_unbreaking(&Item::DIAMOND_CHESTPLATE, 3);
        let mut applied: u32 = 0;
        for _ in 0..500 {
            if stack.damage_item(1) != DamageResult::Untouched {
                applied += 1;
            }
        }
        // ~350 expected with 70% probability, ±5σ confidence (300–400 window, ~99.7% non-flaky).
        assert!(
            (300..=400).contains(&applied),
            "Unbreaking III armor: expected ~350 applications in 500 trials, got {applied}"
        );
    }

    // ── enchant ──────────────────────────────────────────────────────

    fn enchantments_entry_count(stack: &ItemStack) -> usize {
        stack
            .patch
            .iter()
            .filter(|(id, _)| *id == DataComponent::Enchantments)
            .count()
    }

    fn held_enchantments(stack: &ItemStack) -> Vec<(&'static str, i32)> {
        stack
            .get_data_component::<EnchantmentsImpl>()
            .expect("the removed component must have been replaced")
            .enchantment
            .iter()
            .map(|(enchantment, level)| (enchantment.registry_key, *level))
            .collect()
    }

    #[test]
    fn enchanting_over_a_removed_enchantments_component_replaces_it() {
        let mut stack = iron_sword();
        stack.enchant(&Enchantment::SHARPNESS, 1);
        stack.remove_data_component(DataComponent::Enchantments);

        stack.enchant(&Enchantment::SHARPNESS, 3);
        stack.enchant(&Enchantment::UNBREAKING, 2);

        assert_eq!(
            enchantments_entry_count(&stack),
            1,
            "enchanting must not push a second entry"
        );
        assert_eq!(
            held_enchantments(&stack),
            vec![
                (Enchantment::SHARPNESS.registry_key, 3),
                (Enchantment::UNBREAKING.registry_key, 2)
            ]
        );
        assert!(stack.has_enchantments());
    }

    #[test]
    fn adding_an_enchantment_over_a_removed_component_replaces_it() {
        let mut stack = iron_sword();
        stack.add_enchantment(&Enchantment::SHARPNESS, 1);
        stack.remove_data_component(DataComponent::Enchantments);

        stack.add_enchantment(&Enchantment::SHARPNESS, 3);
        stack.add_enchantment(&Enchantment::UNBREAKING, 2);

        assert_eq!(
            enchantments_entry_count(&stack),
            1,
            "adding an enchantment must not push a second entry"
        );
        assert_eq!(
            held_enchantments(&stack),
            vec![
                (Enchantment::SHARPNESS.registry_key, 3),
                (Enchantment::UNBREAKING.registry_key, 2)
            ]
        );
        assert!(stack.has_enchantments());
    }

    // ── set_damage ───────────────────────────────────────────────────

    #[test]
    fn set_damage_negative_clamps_to_zero() {
        let cases: &[i32] = &[-1, -10, -100, i32::MIN];
        for &amount in cases {
            let mut stack = iron_sword();
            stack.set_damage(amount);
            assert_eq!(
                stack.get_damage(),
                0,
                "damage should clamp to 0 for set_damage({amount})"
            );
        }
    }

    #[test]
    fn data_component_metadata_matches_vanilla_26_3() {
        // In vanilla 26.3, only minecraft:damage ignores swap animation
        assert!(DataComponent::Damage.ignore_swap_animation());
        assert!(!DataComponent::MaxDamage.ignore_swap_animation());
        assert!(!DataComponent::CustomData.ignore_swap_animation());

        // In vanilla 26.3, exactly 3 components are transient:
        // creative_slot_lock, additional_trade_cost, and map_post_processing
        assert!(DataComponent::CreativeSlotLock.is_transient());
        assert!(!DataComponent::CreativeSlotLock.is_persistent());

        assert!(DataComponent::AdditionalTradeCost.is_transient());
        assert!(!DataComponent::AdditionalTradeCost.is_persistent());

        assert!(DataComponent::MapPostProcessing.is_transient());
        assert!(!DataComponent::MapPostProcessing.is_persistent());

        // Other components must be persistent
        assert!(DataComponent::Damage.is_persistent());
        assert!(DataComponent::CustomName.is_persistent());
        assert!(DataComponent::Enchantments.is_persistent());
    }

    #[test]
    fn transient_components_are_omitted_from_nbt_saving() {
        let mut stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
        // Add a transient component and a persistent component
        stack.patch.push((
            DataComponent::AdditionalTradeCost,
            Some(crate::data_component_impl::AdditionalTradeCostImpl { cost: 0 }.to_dyn()),
        ));
        stack.patch.push((
            DataComponent::Damage,
            Some(DamageImpl { damage: 10 }.to_dyn()),
        ));

        let compound = stack.to_nbt().expect("stack saves");

        let components = compound
            .get_compound("components")
            .expect("components compound missing");

        assert!(
            !components.has("minecraft:additional_trade_cost"),
            "transient component must not be saved to NBT"
        );
        assert!(
            components.has("minecraft:damage"),
            "persistent component must be saved to NBT"
        );

        // Verify round-trip does not contain transient component
        let loaded = ItemStack::read_item_stack(&compound).expect("failed to load item stack");
        assert_eq!(loaded.patch.len(), 1);
        assert_eq!(loaded.patch[0].0, DataComponent::Damage);
    }

    #[test]
    fn damage_item_without_breaking_clamps_before_break() {
        let mut trident = ItemStack::new(1, &Item::TRIDENT);
        assert_eq!(trident.get_max_damage(), Some(250));

        assert_eq!(
            trident.damage_item_without_breaking(300),
            DamageResult::Damaged
        );
        assert_eq!(trident.get_damage(), 249);
        assert_eq!(trident.item_count, 1);
        assert!(trident.next_damage_will_break());

        assert_eq!(
            trident.damage_item_without_breaking(1),
            DamageResult::Untouched
        );
        assert_eq!(trident.get_damage(), 249);
    }
}
