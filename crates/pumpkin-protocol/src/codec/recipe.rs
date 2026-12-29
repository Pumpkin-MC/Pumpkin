use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Potion;
use pumpkin_data::recipes::RecipeCategoryTypes;
use pumpkin_data::tag::Taggable;
use pumpkin_nbt::tag::NbtTag;

#[derive(Clone)]
pub enum OwnedRecipeIngredient {
    Simple(String),
    Tagged(String),
    OneOf(Vec<String>),
    Exact(ItemStack),
    ExactOneOf(Vec<ItemStack>),
    CustomData {
        item: String,
        key: String,
        value: Option<String>,
    },
}

impl std::fmt::Debug for OwnedRecipeIngredient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Simple(id) => f.debug_tuple("Simple").field(id).finish(),
            Self::Tagged(tag) => f.debug_tuple("Tagged").field(tag).finish(),
            Self::OneOf(ids) => f.debug_tuple("OneOf").field(ids).finish(),
            Self::Exact(stack) => f
                .debug_struct("Exact")
                .field("item", &stack.item.registry_key)
                .field("has_components", &!stack.patch.is_empty())
                .finish(),
            Self::ExactOneOf(stacks) => f
                .debug_struct("ExactOneOf")
                .field("count", &stacks.len())
                .finish(),
            Self::CustomData { item, key, value } => f
                .debug_struct("CustomData")
                .field("item", item)
                .field("key", key)
                .field("value", value)
                .finish(),
        }
    }
}

impl OwnedRecipeIngredient {
    #[must_use]
    pub fn match_item(&self, item: &Item) -> bool {
        match self {
            Self::Simple(id) | Self::CustomData { item: id, .. } => {
                let name = format!("minecraft:{}", item.registry_key);
                name == *id
            }
            Self::Tagged(tag) => item.is_tagged_with(tag).unwrap_or(false),
            Self::OneOf(ids) => {
                let name = format!("minecraft:{}", item.registry_key);
                ids.contains(&name)
            }
            Self::Exact(stack) => !stack.is_empty() && stack.item.id == item.id,
            Self::ExactOneOf(stacks) => stacks
                .iter()
                .any(|stack| !stack.is_empty() && stack.item.id == item.id),
        }
    }

    #[must_use]
    pub fn match_stack(&self, stack: &ItemStack) -> bool {
        if stack.is_empty() {
            return false;
        }
        let exact = |expected: &ItemStack| {
            // Both stacks inherit the same defaults. Only patched keys can differ.
            !expected.is_empty()
                && stack.item.id == expected.item.id
                && stack.patch.iter().chain(&expected.patch).all(|(id, _)| {
                    match (
                        stack.get_data_component_by_id(*id),
                        expected.get_data_component_by_id(*id),
                    ) {
                        (Some(actual), Some(required)) => actual.equal(required),
                        (None, None) => true,
                        _ => false,
                    }
                })
        };
        match self {
            Self::Simple(_) | Self::Tagged(_) | Self::OneOf(_) => self.match_item(stack.item),
            Self::Exact(expected) => exact(expected),
            Self::ExactOneOf(expected_list) => expected_list.iter().any(exact),
            Self::CustomData { item, key, value } => {
                let name = format!("minecraft:{}", stack.item.registry_key);
                if name != *item {
                    return false;
                }
                let Some(compound) = stack.custom_data_compound() else {
                    return false;
                };
                // Support both top-level keys (set_raw_custom_data) and namespaced keys
                // stored via ItemStack::set_custom_data(namespace, subkey, value).
                let tag = compound.get(key).cloned().or_else(|| {
                    key.split_once(':')
                        .and_then(|(ns, subkey)| stack.get_custom_data(ns, subkey))
                });
                let Some(tag) = tag else {
                    return false;
                };
                let Some(expected) = value else {
                    return true;
                };
                match tag {
                    NbtTag::String(s) => s.as_ref() == expected.as_str(),
                    NbtTag::Byte(v) => v.to_string() == *expected,
                    NbtTag::Short(v) => v.to_string() == *expected,
                    NbtTag::Int(v) => v.to_string() == *expected,
                    NbtTag::Long(v) => v.to_string() == *expected,
                    NbtTag::Float(v) => v.to_string() == *expected,
                    NbtTag::Double(v) => v.to_string() == *expected,
                    _ => false,
                }
            }
        }
    }

    #[must_use]
    pub const fn is_component_aware(&self) -> bool {
        matches!(
            self,
            Self::Exact(_) | Self::ExactOneOf(_) | Self::CustomData { .. }
        )
    }
}

/// Optional per-ingredient crafting remainder or tool durability behavior.
#[derive(Clone)]
pub enum OwnedCraftingRemainder {
    /// Leave this item stack in the crafting slot after consuming 1 input.
    Item(ItemStack),
    /// Increase the input item's damage by this amount (breaking it if `damage >= max_damage`).
    Damage(u32),
    /// Consume the input without leaving any remainder (suppressing vanilla remainders).
    Consume,
}

impl std::fmt::Debug for OwnedCraftingRemainder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Item(stack) => f
                .debug_struct("Item")
                .field("item", &stack.item.registry_key)
                .field("count", &stack.item_count)
                .finish(),
            Self::Damage(amount) => f.debug_tuple("Damage").field(amount).finish(),
            Self::Consume => write!(f, "Consume"),
        }
    }
}

#[derive(Clone)]
pub struct OwnedRecipeResult {
    pub item_id: String,
    pub count: u8,
    /// Full output stack preserving data components (custom name, lore, enchantments, custom data, etc.).
    pub stack: Option<ItemStack>,
}

impl std::fmt::Debug for OwnedRecipeResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedRecipeResult")
            .field("item_id", &self.item_id)
            .field("count", &self.count)
            .field(
                "has_components",
                &self.stack.as_ref().is_some_and(|s| !s.patch.is_empty()),
            )
            .finish()
    }
}

impl OwnedRecipeResult {
    #[must_use]
    pub const fn from_id_count(item_id: String, count: u8) -> Self {
        Self {
            item_id,
            count,
            stack: None,
        }
    }

    #[must_use]
    pub fn from_stack(stack: ItemStack) -> Self {
        Self {
            item_id: format!("minecraft:{}", stack.item.registry_key),
            count: stack.item_count,
            stack: Some(stack),
        }
    }

    #[must_use]
    pub fn to_item_stack(&self) -> ItemStack {
        if let Some(stack) = &self.stack {
            return stack.clone();
        }
        let key = self
            .item_id
            .strip_prefix("minecraft:")
            .unwrap_or(&self.item_id);
        Item::from_registry_key(key).map_or_else(
            || ItemStack::EMPTY.clone(),
            |item| ItemStack::new(self.count, item),
        )
    }
}

#[derive(Clone, Debug)]
pub struct DynamicFuel {
    pub id: String,
    pub ingredient: OwnedRecipeIngredient,
    pub burn_ticks: u32,
}

#[derive(Clone, Debug)]
pub enum OwnedCraftingRecipe {
    Shaped {
        recipe_id: Option<String>,
        category: RecipeCategoryTypes,
        group: Option<String>,
        show_notification: bool,
        key: Vec<(char, OwnedRecipeIngredient)>,
        pattern: Vec<String>,
        result: OwnedRecipeResult,
        remainders: Vec<(char, OwnedCraftingRemainder)>,
        permission: Option<String>,
    },
    Shapeless {
        recipe_id: Option<String>,
        category: RecipeCategoryTypes,
        group: Option<String>,
        show_notification: bool,
        ingredients: Vec<OwnedRecipeIngredient>,
        result: OwnedRecipeResult,
        remainders: Vec<Option<OwnedCraftingRemainder>>,
        permission: Option<String>,
    },
    Transmute {
        recipe_id: Option<String>,
        category: RecipeCategoryTypes,
        group: Option<String>,
        input: OwnedRecipeIngredient,
        material: OwnedRecipeIngredient,
        result: OwnedRecipeResult,
        permission: Option<String>,
    },
}

impl OwnedCraftingRecipe {
    #[must_use]
    pub fn permission(&self) -> Option<&str> {
        match self {
            Self::Shaped { permission, .. }
            | Self::Shapeless { permission, .. }
            | Self::Transmute { permission, .. } => permission.as_deref(),
        }
    }

    #[must_use]
    pub fn has_component_ingredient(&self) -> bool {
        match self {
            Self::Shaped { key, .. } => key.iter().any(|(_, ing)| ing.is_component_aware()),
            Self::Shapeless { ingredients, .. } => ingredients
                .iter()
                .any(OwnedRecipeIngredient::is_component_aware),
            Self::Transmute {
                input, material, ..
            } => input.is_component_aware() || material.is_component_aware(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OwnedCookingRecipe {
    pub recipe_id: String,
    pub category: RecipeCategoryTypes,
    pub group: Option<String>,
    pub ingredient: OwnedRecipeIngredient,
    pub cooking_time: i32,
    pub experience: f32,
    pub result: OwnedRecipeResult,
    pub permission: Option<String>,
}

#[derive(Clone, Debug)]
pub enum OwnedCookingRecipeType {
    Blasting(OwnedCookingRecipe),
    Smelting(OwnedCookingRecipe),
    Smoking(OwnedCookingRecipe),
    CampfireCooking(OwnedCookingRecipe),
}

#[derive(Clone, Debug)]
pub struct OwnedBrewingRecipe {
    pub recipe_id: String,
    pub input_item: String,
    pub input_potion: Option<String>,
    pub reagent: OwnedRecipeIngredient,
    pub output_item: String,
    pub output_potion: Option<String>,
    pub permission: Option<String>,
}

impl OwnedBrewingRecipe {
    #[must_use]
    pub fn potion(name: &str) -> Option<&'static Potion> {
        Potion::from_name(name.strip_prefix("minecraft:").unwrap_or(name))
    }

    #[must_use]
    pub fn matches_input_item(&self, item: &Item) -> bool {
        self.input_item
            .strip_prefix("minecraft:")
            .unwrap_or(&self.input_item)
            == item.registry_key
    }
}

#[derive(Clone, Debug)]
pub struct OwnedStonecutterRecipe {
    pub recipe_id: String,
    pub group: Option<String>,
    pub ingredient: OwnedRecipeIngredient,
    pub result: OwnedRecipeResult,
    pub permission: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OwnedSmithingTransformRecipe {
    pub recipe_id: String,
    pub template: OwnedRecipeIngredient,
    pub base: OwnedRecipeIngredient,
    pub addition: OwnedRecipeIngredient,
    pub result: OwnedRecipeResult,
    pub permission: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OwnedSmithingTrimRecipe {
    pub recipe_id: String,
    pub template: OwnedRecipeIngredient,
    pub base: OwnedRecipeIngredient,
    pub addition: OwnedRecipeIngredient,
    pub pattern: String,
    pub permission: Option<String>,
}

#[derive(Clone, Debug)]
pub struct OwnedSpecialCraftingRecipe {
    pub recipe_id: String,
    pub category: RecipeCategoryTypes,
}

#[derive(Clone, Debug)]
pub enum DynamicRecipe {
    Crafting(OwnedCraftingRecipe),
    Cooking(OwnedCookingRecipeType),
    Brewing(OwnedBrewingRecipe),
    Stonecutting(OwnedStonecutterRecipe),
    SmithingTransform(OwnedSmithingTransformRecipe),
    SmithingTrim(OwnedSmithingTrimRecipe),
    SpecialCrafting(OwnedSpecialCraftingRecipe),
}

impl DynamicRecipe {
    #[must_use]
    pub fn recipe_id(&self) -> Option<&str> {
        match self {
            Self::Crafting(
                OwnedCraftingRecipe::Shaped { recipe_id, .. }
                | OwnedCraftingRecipe::Shapeless { recipe_id, .. }
                | OwnedCraftingRecipe::Transmute { recipe_id, .. },
            ) => recipe_id.as_deref(),
            Self::Cooking(
                OwnedCookingRecipeType::Blasting(r)
                | OwnedCookingRecipeType::Smelting(r)
                | OwnedCookingRecipeType::Smoking(r)
                | OwnedCookingRecipeType::CampfireCooking(r),
            ) => Some(&r.recipe_id),
            Self::Brewing(r) => Some(&r.recipe_id),
            Self::Stonecutting(r) => Some(&r.recipe_id),
            Self::SmithingTransform(r) => Some(&r.recipe_id),
            Self::SmithingTrim(r) => Some(&r.recipe_id),
            Self::SpecialCrafting(r) => Some(&r.recipe_id),
        }
    }

    #[must_use]
    pub fn permission(&self) -> Option<&str> {
        match self {
            Self::Crafting(r) => r.permission(),
            Self::Cooking(
                OwnedCookingRecipeType::Blasting(r)
                | OwnedCookingRecipeType::Smelting(r)
                | OwnedCookingRecipeType::Smoking(r)
                | OwnedCookingRecipeType::CampfireCooking(r),
            ) => r.permission.as_deref(),
            Self::Brewing(r) => r.permission.as_deref(),
            Self::Stonecutting(r) => r.permission.as_deref(),
            Self::SmithingTransform(r) => r.permission.as_deref(),
            Self::SmithingTrim(r) => r.permission.as_deref(),
            Self::SpecialCrafting(_) => None,
        }
    }

    #[must_use]
    pub fn group(&self) -> Option<&str> {
        match self {
            Self::Crafting(
                OwnedCraftingRecipe::Shaped { group, .. }
                | OwnedCraftingRecipe::Shapeless { group, .. }
                | OwnedCraftingRecipe::Transmute { group, .. },
            ) => group.as_deref(),
            Self::Cooking(
                OwnedCookingRecipeType::Blasting(r)
                | OwnedCookingRecipeType::Smelting(r)
                | OwnedCookingRecipeType::Smoking(r)
                | OwnedCookingRecipeType::CampfireCooking(r),
            ) => r.group.as_deref(),
            Self::Stonecutting(r) => r.group.as_deref(),
            Self::Brewing(_)
            | Self::SmithingTransform(_)
            | Self::SmithingTrim(_)
            | Self::SpecialCrafting(_) => None,
        }
    }

    #[must_use]
    pub fn output_stack(&self) -> Option<ItemStack> {
        match self {
            Self::Crafting(
                OwnedCraftingRecipe::Shaped { result, .. }
                | OwnedCraftingRecipe::Shapeless { result, .. }
                | OwnedCraftingRecipe::Transmute { result, .. },
            ) => Some(result.to_item_stack()),
            Self::Cooking(
                OwnedCookingRecipeType::Blasting(r)
                | OwnedCookingRecipeType::Smelting(r)
                | OwnedCookingRecipeType::Smoking(r)
                | OwnedCookingRecipeType::CampfireCooking(r),
            ) => Some(r.result.to_item_stack()),
            Self::Stonecutting(r) => Some(r.result.to_item_stack()),
            Self::SmithingTransform(r) => Some(r.result.to_item_stack()),
            Self::Brewing(r) => {
                let item = Item::from_registry_key(&r.output_item)?;
                // A bottle conversion with no fixed base potion inherits it from the input.
                let name = r.output_potion.as_deref().or(r.input_potion.as_deref())?;
                let potion = OwnedBrewingRecipe::potion(name)?;
                let mut stack = ItemStack::new(1, item);
                stack.set_data_component(pumpkin_data::data_component_impl::PotionContentsImpl {
                    potion_id: Some(i32::from(potion.id)),
                    custom_color: None,
                    custom_effects: Vec::new(),
                    custom_name: None,
                });
                Some(stack)
            }
            Self::SmithingTrim(_) | Self::SpecialCrafting(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::data_component_impl::{CustomNameImpl, DamageImpl};

    #[test]
    fn exact_matches_explicit_default_damage() -> Result<(), &'static str> {
        use pumpkin_nbt::compound::NbtCompound;

        let mut components = NbtCompound::new();
        components.put_int("minecraft:damage", 0);
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", "minecraft:diamond_pickaxe".into());
        nbt.put_compound("components", components);
        let mut loaded = ItemStack::read_item_stack(&nbt).ok_or("invalid pickaxe")?;
        let exact = OwnedRecipeIngredient::Exact(ItemStack::new(1, &Item::DIAMOND_PICKAXE));
        assert!(exact.match_stack(&loaded));
        loaded.set_damage(1);
        assert!(!exact.match_stack(&loaded));
        Ok(())
    }

    #[test]
    fn exact_vs_custom_data_ingredient_matching() {
        let mut ruby = ItemStack::new(1, &Item::DIAMOND);
        ruby.set_custom_data("my_plugin", "item_id", NbtTag::String("ruby".into()));

        let mut renamed_damaged_ruby = ruby.clone();
        renamed_damaged_ruby.set_data_component(CustomNameImpl {
            name: pumpkin_util::text::TextComponent::text("Shiny Ruby"),
        });
        renamed_damaged_ruby.set_data_component(DamageImpl { damage: 5 });

        let plain_diamond = ItemStack::new(1, &Item::DIAMOND);

        let exact = OwnedRecipeIngredient::Exact(ruby.clone());
        assert!(exact.match_stack(&ruby));
        assert!(!exact.match_stack(&renamed_damaged_ruby));
        assert!(!exact.match_stack(&plain_diamond));

        let custom_data_val = OwnedRecipeIngredient::CustomData {
            item: "minecraft:diamond".to_string(),
            key: "my_plugin:item_id".to_string(),
            value: Some("ruby".to_string()),
        };
        assert!(custom_data_val.match_stack(&ruby));
        assert!(custom_data_val.match_stack(&renamed_damaged_ruby));
        assert!(!custom_data_val.match_stack(&plain_diamond));

        let custom_data_presence = OwnedRecipeIngredient::CustomData {
            item: "minecraft:diamond".to_string(),
            key: "my_plugin:item_id".to_string(),
            value: None,
        };
        assert!(custom_data_presence.match_stack(&renamed_damaged_ruby));
        assert!(!custom_data_presence.match_stack(&plain_diamond));

        let wrong_value = OwnedRecipeIngredient::CustomData {
            item: "minecraft:diamond".to_string(),
            key: "my_plugin:item_id".to_string(),
            value: Some("sapphire".to_string()),
        };
        assert!(!wrong_value.match_stack(&ruby));

        let numeric = OwnedRecipeIngredient::CustomData {
            item: "minecraft:diamond".into(),
            key: "my_plugin:item_id".into(),
            value: Some("1.5".into()),
        };
        for tag in [NbtTag::Float(1.5), NbtTag::Double(1.5)] {
            ruby.set_custom_data("my_plugin", "item_id", tag);
            assert!(numeric.match_stack(&ruby));
            assert!(!custom_data_val.match_stack(&ruby));
        }
    }
}
