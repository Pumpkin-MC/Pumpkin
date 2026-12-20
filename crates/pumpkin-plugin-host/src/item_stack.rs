use crate::HostResult;
use pumpkin_core::entity::attributes::ModifierOperation;
use pumpkin_data::data_component_impl::combat::{Modifier, Operation};
use pumpkin_data::data_component_impl::{
    AttributeModifiersImpl, CustomNameImpl, EnchantmentsImpl, LoreImpl, MAX_ENCHANTMENT_LEVEL,
};
use pumpkin_macros::api;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::data_component::{deserialize, serialize};
use std::{borrow::Cow, sync::Arc};
use tokio::sync::Mutex;

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &["common.nbt-entry", "common.nbt-tree", "common.nbt-tag"];

#[api(import = "attributes", constants = pumpkin_data::attributes::Attributes)]
pub type Attribute = &'static pumpkin_data::attributes::Attributes;
#[api(import = "attributes", name = "attribute-modifier")]
pub type AttributeModifier = pumpkin_core::entity::attributes::Modifier;
#[api(import = "data-components")]
pub type DataComponent = pumpkin_data::data_component::DataComponent;
#[api(import = "enchantments", name = "enchantment")]
pub type Enchantment = &'static pumpkin_data::Enchantment;
#[api(import = "enchantments")]
pub type AttributeModifierSlot = pumpkin_data::enchantment::AttributeModifierSlot;
#[api(resource = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

// Decoding can fail before the call. Each operation chooses how to report it.
#[api(import = "common", name = "nbt-tree")]
pub type NbtInput = Result<NbtTag, String>;
#[api(import = "common", name = "nbt-tree")]
pub type NbtOutput = NbtTag;

/// Represents an enchantment and its level.
#[api]
pub struct EnchantmentValue {
    pub enchantment: Enchantment,
    pub level: u32,
}

/// Represents a custom enchantment and its level on an item stack.
#[api]
pub struct CustomEnchantmentValue {
    pub enchantment_id: String,
    pub level: u32,
}

/// Represents an attribute modifier applied to an item stack for a specific slot.
#[api]
pub struct ItemAttributeModifier {
    pub attribute: Attribute,
    pub modifier: AttributeModifier,
    pub slot: AttributeModifierSlot,
}

/// Represents a data component and its serialized value.
#[api]
pub struct DataComponentValue {
    pub component: DataComponent,
    /// The serialized value of the component.
    pub value: Vec<u8>,
}

pub type SharedStack = Arc<Mutex<pumpkin_data::item_stack::ItemStack>>;

#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct ItemStack(pub SharedStack);

/// Returns whether the item with `item-name` (e.g. `"minecraft:diamond_pickaxe"` or `"diamond_pickaxe"`) belongs to `tag` (e.g. `"#minecraft:pickaxes"` or `"c:tools"`).
#[api]
#[must_use]
pub fn is_item_in_tag(item_name: &str, tag: &str) -> bool {
    use pumpkin_data::tag::Taggable;
    let key = item_name.strip_prefix("minecraft:").unwrap_or(item_name);
    let Some(item) = pumpkin_data::item::Item::from_registry_key(key) else {
        return false;
    };
    item.is_tagged_with(tag).unwrap_or(false)
}

/// Returns the registry keys of all items in `tag` (e.g. `"minecraft:pickaxes"` or `"c:ores"`).
#[api]
#[must_use]
pub fn get_items_in_tag(tag: &str) -> Vec<String> {
    use pumpkin_data::tag::Taggable;
    pumpkin_data::item::Item::get_tag_values(tag)
        .map(|vals| vals.iter().map(|s| (*s).to_string()).collect())
        .unwrap_or_default()
}

/// Returns all item tags that the item with `item-name` belongs to.
#[api]
#[must_use]
pub fn get_item_tags(item_name: &str) -> Vec<String> {
    let key = item_name.strip_prefix("minecraft:").unwrap_or(item_name);
    let Some(item) = pumpkin_data::item::Item::from_registry_key(key) else {
        return Vec::new();
    };
    tags(item.id)
}

fn tags(item_id: u16) -> Vec<String> {
    pumpkin_data::tag::get_latest_map(pumpkin_data::tag::RegistryKey::Item)
        .entries()
        .filter(|(_, tag)| tag.1.contains(&item_id))
        .map(|(name, _)| (*name).to_string())
        .collect()
}

fn find_vanilla_enchantment(id: &str) -> Option<&'static pumpkin_data::Enchantment> {
    pumpkin_data::Enchantment::from_name(id).or_else(|| {
        id.strip_prefix("minecraft:")
            .and_then(pumpkin_data::Enchantment::from_name)
    })
}

#[api(resource = "item-stack", mapped)]
impl ItemStack {
    #[api(constructor)]
    #[must_use]
    pub fn new(registry_key: &str, count: u8) -> Self {
        let item = pumpkin_data::item::Item::from_registry_key(
            registry_key
                .strip_prefix("minecraft:")
                .unwrap_or(registry_key),
        )
        .unwrap_or(&pumpkin_data::item::Item::AIR);
        let stack = pumpkin_data::item_stack::ItemStack::new(count, item);
        Self(Arc::new(Mutex::new(stack)))
    }

    /// Returns the unique registry key of the item (e.g., "minecraft:diamond").
    pub async fn get_registry_key(&self) -> String {
        let stack = self.0.lock().await;
        stack.item.registry_key.to_string()
    }

    /// Returns the number of items in the stack.
    pub async fn get_count(&self) -> u8 {
        let stack = self.0.lock().await;
        stack.item_count
    }

    /// Sets the number of items in the stack.
    pub async fn set_count(&self, count: u8) {
        let mut stack = self.0.lock().await;
        stack.item_count = count;
    }

    /// Returns the maximum number of items that can be in this stack.
    pub async fn get_max_count(&self) -> u8 {
        let stack = self.0.lock().await;
        stack.get_max_stack_size()
    }

    /// Creates an independent copy of this item stack.
    #[api(name = "clone")]
    pub async fn copy(&self) -> Self {
        let cloned = self.0.lock().await.clone();
        Self(Arc::new(Mutex::new(cloned)))
    }

    /// Creates a copy of this item stack with the specified count.
    pub async fn with_count(&self, count: u8) -> Self {
        let cloned = self.0.lock().await.copy_with_count(count);
        Self(Arc::new(Mutex::new(cloned)))
    }

    /// Checks whether this item stack has the same item type and data components as another stack (ignoring count).
    pub async fn is_similar(&self, other: Self) -> bool {
        let other_stack = other.0.lock().await.clone();
        let stack = self.0.lock().await;
        stack.are_items_and_components_equal(&other_stack)
    }

    /// Returns the current durability damage on this item stack (0 if undamaged).
    pub async fn get_damage(&self) -> i32 {
        let stack = self.0.lock().await;
        stack.get_damage()
    }

    /// Sets the durability damage on this item stack.
    pub async fn set_damage(&self, damage: i32) {
        let mut stack = self.0.lock().await;
        stack.set_damage(damage);
    }

    /// Applies `amount` durability damage to this item stack, respecting Unbreaking and unbreakable state.
    /// Returns `true` if the item broke and was depleted.
    pub async fn damage_item(&self, amount: i32) -> bool {
        let mut stack = self.0.lock().await;
        stack.damage_item(amount) == pumpkin_data::item_stack::DamageResult::Broken
    }

    /// Returns the maximum durability damage this item stack can take (0 if not damageable).
    pub async fn get_max_damage(&self) -> i32 {
        let stack = self.0.lock().await;
        stack.get_max_damage().unwrap_or(0)
    }

    /// Returns whether this item stack can take durability damage.
    pub async fn is_damageable(&self) -> bool {
        let stack = self.0.lock().await;
        stack.is_damageable()
    }

    /// Returns whether this item stack has the unbreakable component.
    pub async fn is_unbreakable(&self) -> bool {
        let stack = self.0.lock().await;
        stack.is_unbreakable()
    }

    /// Sets or removes the unbreakable component on this item stack.
    pub async fn set_unbreakable(&self, unbreakable: bool) {
        let mut stack = self.0.lock().await;
        if unbreakable {
            stack.set_data_component(pumpkin_data::data_component_impl::UnbreakableImpl);
        } else {
            stack.remove_data_component(pumpkin_data::data_component::DataComponent::Unbreakable);
        }
    }

    /// Returns whether this item belongs to the specified item tag (e.g. `"minecraft:pickaxes"` or `"#c:tools"`).
    pub async fn has_tag(&self, tag: String) -> bool {
        use pumpkin_data::tag::Taggable;
        let stack = self.0.lock().await;
        stack.item.is_tagged_with(&tag).unwrap_or(false)
    }

    /// Returns all item tags this item belongs to.
    pub async fn get_tags(&self) -> Vec<String> {
        let stack = self.0.lock().await;
        tags(stack.item.id)
    }

    /// Returns whether this item stack is the correct tool to harvest drops from the specified block (e.g. `"minecraft:diamond_ore"`).
    pub async fn is_correct_for_drops(&self, block_name: String) -> bool {
        let Some(block) = pumpkin_data::Block::from_name(&block_name) else {
            return false;
        };
        let stack = self.0.lock().await;
        stack.is_correct_for_drops(block)
    }

    /// Returns the mining speed multiplier of this item stack against the specified block (1.0 if no tool rule matches).
    pub async fn get_mining_speed(&self, block_name: String) -> f32 {
        let Some(block) = pumpkin_data::Block::from_name(&block_name) else {
            return 1.0;
        };
        let stack = self.0.lock().await;
        stack.get_speed(block)
    }

    /// Returns the anvil repair cost of this item stack.
    pub async fn get_repair_cost(&self) -> i32 {
        let stack = self.0.lock().await;
        stack.get_repair_cost()
    }

    /// Sets the anvil repair cost of this item stack.
    pub async fn set_repair_cost(&self, cost: i32) {
        let mut stack = self.0.lock().await;
        stack.set_repair_cost(cost);
    }

    /// Returns the custom item model resource location override, if set.
    pub async fn get_item_model(&self) -> Option<String> {
        let stack = self.0.lock().await;
        stack
            .get_data_component::<pumpkin_data::data_component_impl::ItemModelImpl>()
            .map(|m| m.id.to_string())
    }

    /// Sets or clears the custom item model resource location override.
    pub async fn set_item_model(&self, model: Option<String>) {
        let mut stack = self.0.lock().await;
        if let Some(model) = model {
            stack.set_data_component(pumpkin_data::data_component_impl::ItemModelImpl {
                id: model.into(),
            });
        } else {
            stack.remove_data_component(pumpkin_data::data_component::DataComponent::ItemModel);
        }
    }

    /// Returns the enchantment glint override, if set.
    pub async fn get_enchantment_glint_override(&self) -> Option<bool> {
        let stack = self.0.lock().await;
        stack
            .get_data_component::<pumpkin_data::data_component_impl::EnchantmentGlintOverrideImpl>()
            .map(|g| g.glint)
    }

    /// Sets or clears the enchantment glint override.
    pub async fn set_enchantment_glint_override(&self, glint: Option<bool>) {
        let mut stack = self.0.lock().await;
        if let Some(glint) = glint {
            stack.set_data_component(
                pumpkin_data::data_component_impl::EnchantmentGlintOverrideImpl { glint },
            );
        } else {
            stack.remove_data_component(
                pumpkin_data::data_component::DataComponent::EnchantmentGlintOverride,
            );
        }
    }

    /// Returns all enchantments on this item stack.
    pub async fn get_enchantments(&self) -> Vec<EnchantmentValue> {
        let stack = self.0.lock().await;
        let mut enchantments = Vec::new();
        if let Some((_, Some(data))) = stack
            .patch
            .iter()
            .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
        {
            for (enc, level) in enc_impl.enchantment.iter() {
                enchantments.push(EnchantmentValue {
                    enchantment: enc,
                    level: *level as u32,
                });
            }
        }
        enchantments
    }

    /// Adds an enchantment to this item stack.
    pub async fn add_enchantment(&self, enchantment: Enchantment, level: u32) {
        let mut stack = self.0.lock().await;
        set_enchantment(&mut stack, enchantment, level);
    }

    /// Removes an enchantment from this item stack.
    pub async fn remove_enchantment(&self, enchantment: Enchantment) {
        let mut stack = self.0.lock().await;
        remove_enchantment(&mut stack, enchantment);
    }

    /// Returns all custom enchantments on this item stack.
    pub async fn get_custom_enchantments(&self) -> Vec<CustomEnchantmentValue> {
        let stack = self.0.lock().await;
        let mut result = Vec::new();

        if let Some(compound) = stack.custom_data_compound()
            && let Some(pumpkin_encs) = compound
                .get("pumpkin:enchantments")
                .and_then(NbtTag::extract_compound)
        {
            for (k, v) in &pumpkin_encs.child_tags {
                if let Some(lvl) = v.extract_int() {
                    result.push(CustomEnchantmentValue {
                        enchantment_id: k.to_string(),
                        level: (lvl.max(1)) as u32,
                    });
                }
            }
        }

        if let Some((_, Some(data))) = stack
            .patch
            .iter()
            .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
        {
            for (enc, level) in enc_impl.enchantment.iter() {
                if !result.iter().any(|e| e.enchantment_id == enc.name) {
                    result.push(CustomEnchantmentValue {
                        enchantment_id: enc.name.to_string(),
                        level: (*level).max(1) as u32,
                    });
                }
            }
        }

        result
    }

    /// Adds a custom enchantment to this item stack.
    pub async fn add_custom_enchantment(&self, enchantment_id: String, level: u32) {
        let mut stack = self.0.lock().await;

        if level == 0 {
            stack.remove_custom_data("pumpkin:enchantments", &enchantment_id);
        } else {
            stack.set_custom_data(
                "pumpkin:enchantments",
                &enchantment_id,
                NbtTag::Int(level as i32),
            );
        }

        if let Some(vanilla) = find_vanilla_enchantment(&enchantment_id) {
            set_enchantment(&mut stack, vanilla, level);
        }
    }

    /// Removes a custom enchantment from this item stack.
    pub async fn remove_custom_enchantment(&self, enchantment_id: String) {
        let mut stack = self.0.lock().await;

        stack.remove_custom_data("pumpkin:enchantments", &enchantment_id);

        if let Some(vanilla) = find_vanilla_enchantment(&enchantment_id) {
            remove_enchantment(&mut stack, vanilla);
        }
    }

    /// Returns the level of a custom enchantment on this item stack, if present.
    pub async fn get_custom_enchantment_level(&self, enchantment_id: String) -> Option<u32> {
        let stack = self.0.lock().await;

        if let Some(NbtTag::Int(level)) =
            stack.get_custom_data("pumpkin:enchantments", &enchantment_id)
        {
            return Some(level.max(1) as u32);
        }

        if let Some(vanilla) = find_vanilla_enchantment(&enchantment_id)
            && let Some((_, Some(data))) = stack
                .patch
                .iter()
                .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
            && let Some((_, level)) = enc_impl
                .enchantment
                .iter()
                .find(|(e, _)| e.id == vanilla.id)
        {
            return Some((*level).max(1) as u32);
        }

        None
    }

    /// Returns whether this item stack has a specific custom enchantment.
    pub async fn has_custom_enchantment(&self, enchantment_id: String) -> bool {
        let stack = self.0.lock().await;

        if stack.has_custom_data("pumpkin:enchantments", &enchantment_id) {
            return true;
        }

        if let Some(vanilla) = find_vanilla_enchantment(&enchantment_id)
            && let Some((_, Some(data))) = stack
                .patch
                .iter()
                .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
        {
            return enc_impl.enchantment.iter().any(|(e, _)| e.id == vanilla.id);
        }

        false
    }

    /// Returns all attribute modifiers on this item stack.
    pub async fn get_attribute_modifiers(&self) -> Vec<ItemAttributeModifier> {
        let stack = self.0.lock().await;
        let mut modifiers = Vec::new();
        if let Some(comp) = stack.get_data_component::<AttributeModifiersImpl>() {
            for m in comp.attribute_modifiers.iter() {
                modifiers.push(ItemAttributeModifier {
                    attribute: m.r#type,
                    modifier: AttributeModifier {
                        id: m.id.to_string(),
                        amount: m.amount,
                        operation: match m.operation {
                            Operation::AddValue => ModifierOperation::Add,
                            Operation::AddMultipliedBase => ModifierOperation::MultiplyBase,
                            Operation::AddMultipliedTotal => ModifierOperation::MultiplyTotal,
                        },
                    },
                    slot: m.slot.clone(),
                });
            }
        }
        modifiers
    }

    /// Adds an attribute modifier to this item stack.
    pub async fn add_attribute_modifier(&self, modifier: ItemAttributeModifier) {
        let mut stack = self.0.lock().await;
        let attr = modifier.attribute;
        let slot = modifier.slot;
        let op = match modifier.modifier.operation {
            ModifierOperation::Add => Operation::AddValue,
            ModifierOperation::MultiplyBase => Operation::AddMultipliedBase,
            ModifierOperation::MultiplyTotal => Operation::AddMultipliedTotal,
        };
        let mod_id = modifier.modifier.id;

        let mut current_mods = stack
            .get_data_component::<AttributeModifiersImpl>()
            .map_or_else(Vec::new, |comp| {
                comp.attribute_modifiers.clone().into_owned()
            });

        current_mods.retain(|m| !(m.r#type == attr && m.id.as_ref() == mod_id && m.slot == slot));
        current_mods.push(Modifier {
            r#type: attr,
            id: Cow::Owned(mod_id),
            amount: modifier.modifier.amount,
            operation: op,
            slot,
            display: pumpkin_data::data_component_impl::ModifierDisplay::Default,
        });

        stack.set_data_component(AttributeModifiersImpl {
            attribute_modifiers: Cow::Owned(current_mods),
        });
    }

    /// Removes all attribute modifiers for a specific attribute from this item stack.
    pub async fn remove_attribute_modifiers(&self, attribute: Attribute) {
        let mut stack = self.0.lock().await;
        let attr = attribute;

        if let Some(comp) = stack.get_data_component::<AttributeModifiersImpl>() {
            let mut current_mods = comp.attribute_modifiers.clone().into_owned();
            current_mods.retain(|m| m.r#type != attr);
            if current_mods.is_empty() {
                stack
                    .patch
                    .retain(|(id, _)| *id != DataComponent::AttributeModifiers);
            } else {
                stack.set_data_component(AttributeModifiersImpl {
                    attribute_modifiers: Cow::Owned(current_mods),
                });
            }
        }
    }

    /// Clears all custom attribute modifiers from this item stack.
    pub async fn clear_attribute_modifiers(&self) {
        let mut stack = self.0.lock().await;
        stack
            .patch
            .retain(|(id, _)| *id != DataComponent::AttributeModifiers);
    }

    /// Returns the lore of this item stack.
    pub async fn get_lore(&self) -> Vec<TextComponent> {
        self.0
            .lock()
            .await
            .get_data_component::<LoreImpl>()
            .map_or_else(Vec::new, |lore| lore.lines.clone())
    }

    /// Sets the lore of this item stack.
    pub async fn set_lore(&self, lore: Vec<TextComponent>) {
        self.0.lock().await.set_lore(lore);
    }

    /// Adds a line to the lore of this item stack.
    pub async fn add_lore(&self, line: TextComponent) {
        self.0.lock().await.add_lore(line);
    }

    /// Returns the custom name of this item stack, if set.
    pub async fn get_custom_name(&self) -> Option<TextComponent> {
        let stack = self.0.lock().await;
        if let Some((_, Some(data))) = stack
            .patch
            .iter()
            .find(|(id, _)| *id == DataComponent::CustomName)
            && let Some(name_impl) = data.as_any().downcast_ref::<CustomNameImpl>()
        {
            return Some(name_impl.name.clone());
        }
        None
    }

    /// Sets the custom name of this item stack.
    pub async fn set_custom_name(&self, name: Option<TextComponent>) {
        let mut stack = self.0.lock().await;
        if let Some(name) = name {
            if let Some((_, data)) = stack
                .patch
                .iter_mut()
                .find(|(id, _)| *id == DataComponent::CustomName)
            {
                *data = Some(Box::new(CustomNameImpl { name }));
            } else {
                stack.patch.push((
                    DataComponent::CustomName,
                    Some(Box::new(CustomNameImpl { name })),
                ));
            }
        } else {
            stack
                .patch
                .retain(|(id, _)| *id != DataComponent::CustomName);
        }
    }

    /// Sets a namespaced custom data value on this item stack.
    pub async fn set_custom_data(
        &self,
        namespace: String,
        key: String,
        value: NbtInput,
    ) -> HostResult<(), String> {
        let value = value?;
        let mut stack = self.0.lock().await;
        stack.set_custom_data(&namespace, &key, value);
        Ok(())
    }

    /// Returns a namespaced custom data value from this item stack, if set.
    pub async fn get_custom_data(&self, namespace: String, key: String) -> Option<NbtOutput> {
        let stack = self.0.lock().await;
        stack.get_custom_data(&namespace, &key)
    }

    /// Removes a namespaced custom data value from this item stack.
    pub async fn remove_custom_data(&self, namespace: String, key: String) {
        let mut stack = self.0.lock().await;
        stack.remove_custom_data(&namespace, &key);
    }

    /// Returns whether this item stack has a namespaced custom data value.
    pub async fn has_custom_data(&self, namespace: String, key: String) -> bool {
        let stack = self.0.lock().await;
        stack.has_custom_data(&namespace, &key)
    }

    /// Returns all data components on this item stack.
    pub async fn get_components(&self) -> Vec<DataComponentValue> {
        let stack = self.0.lock().await;
        let mut components = Vec::new();
        for (id, data) in &stack.patch {
            if let Some(data) = data {
                let mut buf = Vec::new();
                if serialize(*id, data.as_ref(), &mut buf).is_ok() {
                    components.push(DataComponentValue {
                        component: *id,
                        value: buf,
                    });
                }
            }
        }
        components
    }

    /// Sets a data component on this item stack.
    pub async fn set_component(&self, component: DataComponent, value: Vec<u8>) {
        let mut stack = self.0.lock().await;
        let id = component;
        let mut cursor = std::io::Cursor::new(value);

        if let Ok(component_impl) = deserialize(id, &mut cursor) {
            if let Some((_, data)) = stack.patch.iter_mut().find(|(pid, _)| *pid == id) {
                *data = Some(component_impl);
            } else {
                stack.patch.push((id, Some(component_impl)));
            }
        }
    }

    /// Removes a data component from this item stack.
    pub async fn remove_component(&self, component: DataComponent) {
        let mut stack = self.0.lock().await;
        let id = component;
        stack.patch.retain(|(pid, _)| *pid != id);
    }

    /// Serializes this item stack into an NBT compound tree, returning none if the stack is empty.
    pub async fn to_nbt(&self) -> Result<Option<NbtOutput>, String> {
        let stack = self.0.lock().await;
        if stack.is_empty() {
            return Ok(None);
        }
        let Some(compound) = stack.to_nbt() else {
            return Err("Failed to serialize non-empty item stack to NBT".to_string());
        };
        Ok(Some(NbtTag::Compound(compound)))
    }

    /// Deserializes an item stack from an NBT compound tree.
    #[must_use]
    pub fn from_nbt(nbt_data: NbtInput) -> Option<Self> {
        let Ok(NbtTag::Compound(compound)) = nbt_data else {
            return None;
        };
        let stack = pumpkin_data::item_stack::ItemStack::read_item_stack(&compound)?;
        Some(Self(Arc::new(Mutex::new(stack))))
    }

    /// Returns the `minecraft:custom_data` NBT compound tree, if present.
    pub async fn get_raw_custom_data(&self) -> Option<NbtOutput> {
        let stack = self.0.lock().await;
        stack
            .get_data_component::<pumpkin_data::data_component_impl::CustomDataImpl>()
            .map(|c| NbtTag::Compound(c.data.clone()))
    }

    /// Sets the `minecraft:custom_data` component directly from an NBT compound tree.
    pub async fn set_raw_custom_data(&self, nbt_data: NbtInput) -> Result<(), String> {
        let tag = nbt_data.map_err(|e| format!("Invalid NBT tree: {e}"))?;
        let NbtTag::Compound(compound) = tag else {
            return Err("Expected a root NBT compound tag for custom data".to_string());
        };
        let mut stack = self.0.lock().await;
        stack.set_data_component(pumpkin_data::data_component_impl::CustomDataImpl::new(
            compound,
        ));
        Ok(())
    }
}

fn set_enchantment(stack: &mut pumpkin_data::item_stack::ItemStack, enc: Enchantment, level: u32) {
    let mut current_encs = if let Some((_, Some(data))) = stack
        .patch
        .iter()
        .find(|(id, _)| *id == DataComponent::Enchantments)
    {
        data.as_any()
            .downcast_ref::<EnchantmentsImpl>()
            .map(|e| e.enchantment.clone().into_owned())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    current_encs.retain(|(e, _)| e.id != enc.id);
    if level > 0 {
        current_encs.push((enc, level.min(MAX_ENCHANTMENT_LEVEL as u32) as i32));
    }

    if let Some((_, data)) = stack
        .patch
        .iter_mut()
        .find(|(id, _)| *id == DataComponent::Enchantments)
    {
        *data = Some(Box::new(EnchantmentsImpl {
            enchantment: Cow::from(current_encs),
        }));
    } else {
        stack.patch.push((
            DataComponent::Enchantments,
            Some(Box::new(EnchantmentsImpl {
                enchantment: Cow::from(current_encs),
            })),
        ));
    }
}

fn remove_enchantment(stack: &mut pumpkin_data::item_stack::ItemStack, enc: Enchantment) {
    if let Some((_, Some(data))) = stack
        .patch
        .iter_mut()
        .find(|(id, _)| *id == DataComponent::Enchantments)
        && let Some(enc_impl) = data.as_mut_any().downcast_mut::<EnchantmentsImpl>()
    {
        enc_impl
            .enchantment
            .to_mut()
            .retain(|(e, _)| e.id != enc.id);
    }
}
