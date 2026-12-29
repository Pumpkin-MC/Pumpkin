use crate::HostContext;
use pumpkin_core::server::recipe::{DynamicRecipeInfo, DynamicRecipeKind};
use pumpkin_data::item::Item;
use pumpkin_data::recipes::RecipeCategoryTypes;
use pumpkin_macros::api;
use pumpkin_protocol::codec::recipe::{
    DynamicFuel, DynamicRecipe, OwnedBrewingRecipe, OwnedCookingRecipe, OwnedCookingRecipeType,
    OwnedCraftingRecipe, OwnedCraftingRemainder, OwnedRecipeIngredient, OwnedRecipeResult,
    OwnedSmithingTransformRecipe, OwnedSmithingTrimRecipe, OwnedStonecutterRecipe,
};
use pumpkin_util::identifier::Identifier;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::Mutex;

pub const API_SINCE: &str = "0.1.0";

#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;

/// Recipe category for the recipe book.
#[api]
#[derive(Clone, Copy)]
pub enum RecipeCategory {
    Building,
    Redstone,
    Equipment,
    Misc,
    Food,
    Blocks,
}

/// Represents an ingredient in a recipe (v0.2 frozen shape).
#[api]
pub enum Ingredient {
    /// A specific item (e.g. "minecraft:diamond").
    Item(String),
    /// A tag group of items (e.g., "minecraft:logs").
    Tag(String),
    /// One of multiple specific items.
    OneOf(Vec<String>),
}

/// Matches an item by registry key plus a required `custom_data` NBT entry, ignoring
/// enchantments, custom names, and durability.
#[api(since = "0.3.0")]
pub struct CustomDataIngredient {
    /// Required item registry key (e.g., `"minecraft:diamond"`).
    pub item: String,
    /// Required key in `minecraft:custom_data` (supports `"namespace:key"` or flat key).
    pub key: String,
    /// Optional required stringified value; if `None`, only key presence is required.
    pub value: Option<String>,
}

/// Component-aware recipe ingredient matcher for v0.3 recipes and fuels.
#[api(since = "0.3.0")]
pub enum RecipeIngredient {
    /// A specific item registry key (e.g. `"minecraft:diamond"`).
    Item(String),
    /// A tag group of items (e.g. `"minecraft:logs"`).
    Tag(String),
    /// One of multiple specific item registry keys.
    OneOf(Vec<String>),
    /// Exact item and data-component match (Paper `ExactChoice` parity).
    Exact(ItemStack),
    /// Matches any of the provided stacks by exact item and data components.
    ExactOneOf(Vec<ItemStack>),
    /// Matches item ID plus a required `custom_data` key/value, ignoring unrelated components.
    CustomData(CustomDataIngredient),
}

/// Optional per-ingredient remainder or durability behavior when crafting.
#[api(since = "0.3.0")]
pub enum CraftingRemainder {
    /// Leave this item stack in the crafting slot after consuming 1 input.
    Item(ItemStack),
    /// Increase the input item's damage by N (breaking it when `damage >= max_damage`).
    Damage(u32),
    /// Consume the input without leaving any remainder (suppressing vanilla remainders).
    Consume,
}

/// Crafting ingredient paired with optional custom remainder or durability consumption.
#[api(since = "0.3.0")]
pub struct CraftingIngredient {
    /// Ingredient matcher for this slot.
    pub ingredient: RecipeIngredient,
    /// Optional custom crafting remainder or durability damage behavior.
    pub remainder: Option<CraftingRemainder>,
}

/// Represents a shaped crafting recipe (v0.2 frozen shape).
#[api]
pub struct ShapedRecipe {
    /// The pattern of the recipe (e.g., `["# #", " s ", "# #"]`).
    pub pattern: Vec<String>,
    /// Mapping of characters in the pattern to ingredients.
    pub key: Vec<(String, Ingredient)>,
    /// The resulting item stack.
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
    /// Whether to show a toast notification when the recipe is unlocked.
    pub show_notification: Option<bool>,
}

/// Represents a shaped crafting recipe with v0.3 smart ingredients, remainders, and permission.
#[api(since = "0.3.0")]
pub struct ShapedCraftingRecipe {
    /// The pattern of the recipe (e.g., `["# #", " s ", "# #"]`).
    pub pattern: Vec<String>,
    /// Mapping of characters in the pattern to crafting ingredients.
    pub key: Vec<(String, CraftingIngredient)>,
    /// The resulting item stack.
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
    /// Whether to show a toast notification when the recipe is unlocked.
    pub show_notification: Option<bool>,
    /// Optional permission node required to see and craft this recipe.
    pub permission: Option<String>,
}

/// Represents a shapeless crafting recipe (v0.2 frozen shape).
#[api]
pub struct ShapelessRecipe {
    /// The list of ingredients required.
    pub ingredients: Vec<Ingredient>,
    /// The resulting item stack.
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
}

/// Represents a shapeless crafting recipe with v0.3 smart ingredients, remainders, and permission.
#[api(since = "0.3.0")]
pub struct ShapelessCraftingRecipe {
    /// The list of crafting ingredients required.
    pub ingredients: Vec<CraftingIngredient>,
    /// The resulting item stack.
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
    /// Whether to show a toast notification when the recipe is unlocked.
    pub show_notification: Option<bool>,
    /// Optional permission node required to see and craft this recipe.
    pub permission: Option<String>,
}

/// Represents a cooking recipe (v0.2 frozen shape).
#[api]
pub struct CookingRecipe {
    /// The ingredient to cook.
    pub ingredient: Ingredient,
    /// The resulting item stack.
    pub output: ItemStack,
    /// Experience points awarded.
    pub experience: f32,
    /// Cooking time in ticks.
    pub cooking_time: u32,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
}

/// Cooking recipe paired with its station type for the unified v0.3 `recipe` variant.
#[api(since = "0.3.0")]
pub struct CookingRecipeEntry {
    /// The cooking station type.
    pub station: CookingType,
    /// The component-aware ingredient to cook.
    pub ingredient: RecipeIngredient,
    /// The resulting item stack.
    pub output: ItemStack,
    /// Experience points awarded.
    pub experience: f32,
    /// Cooking time in ticks.
    pub cooking_time: u32,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
    /// Optional permission node required to view this recipe in the recipe book.
    pub permission: Option<String>,
}

/// Represents a stonecutting recipe.
#[api(since = "0.3.0")]
pub struct StonecuttingRecipe {
    /// The input ingredient placed in the stonecutter.
    pub ingredient: RecipeIngredient,
    /// The resulting item stack (preserving full data components).
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// Optional permission node required to see and use this recipe.
    pub permission: Option<String>,
}

/// Represents a smithing transform recipe (e.g. upgrading diamond gear to netherite).
#[api(since = "0.3.0")]
pub struct SmithingTransformRecipe {
    /// The smithing template ingredient.
    pub template: RecipeIngredient,
    /// The base item ingredient whose components are preserved onto the output.
    pub base: RecipeIngredient,
    /// The addition material ingredient.
    pub addition: RecipeIngredient,
    /// The resulting item stack.
    pub output: ItemStack,
    /// Optional permission node required to use this recipe.
    pub permission: Option<String>,
}

/// Represents a smithing armor trim recipe.
#[api(since = "0.3.0")]
pub struct SmithingTrimRecipe {
    /// The trim template ingredient.
    pub template: RecipeIngredient,
    /// The trimmable base item ingredient.
    pub base: RecipeIngredient,
    /// The trim material ingredient.
    pub addition: RecipeIngredient,
    /// The trim pattern resource key (e.g., `"minecraft:coast"`).
    pub pattern: String,
    /// Optional permission node required to use this recipe.
    pub permission: Option<String>,
}

/// Represents a brewing stand recipe.
#[api(since = "0.3.0")]
pub struct BrewingRecipe {
    /// Input bottle/item registry key (e.g., `"minecraft:potion"`).
    pub input_item: String,
    /// Optional required input potion type (e.g., `"minecraft:awkward"`).
    pub input_potion: Option<String>,
    /// Component-aware reagent ingredient placed in the top brewing slot.
    pub reagent: RecipeIngredient,
    /// Output item registry key (e.g., `"minecraft:potion"`).
    pub output_item: String,
    /// Optional output potion type (e.g., `"minecraft:swiftness"`).
    pub output_potion: Option<String>,
    /// Optional permission metadata stored in `RecipeInfo` (not enforced by automated brewing stands).
    pub permission: Option<String>,
}

/// Represents a crafting transmute recipe that preserves the input stack's data components
/// while transforming its item type (e.g. dyeing a shulker box or bundle).
#[api(since = "0.3.0")]
pub struct TransmuteRecipe {
    /// The primary input item whose data components are preserved.
    pub input: RecipeIngredient,
    /// The catalyst/material ingredient.
    pub material: RecipeIngredient,
    /// The resulting item stack (item type, count, and optional extra component patches).
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
    /// Optional permission node required to see and craft this recipe.
    pub permission: Option<String>,
}

/// Unified recipe variant for v0.3 registration.
#[api(since = "0.3.0")]
pub enum Recipe {
    /// Shaped crafting table recipe.
    Shaped(ShapedCraftingRecipe),
    /// Shapeless crafting table recipe.
    Shapeless(ShapelessCraftingRecipe),
    /// Furnace, blast furnace, smoker, or campfire cooking recipe.
    Cooking(CookingRecipeEntry),
    /// Stonecutter recipe.
    Stonecutting(StonecuttingRecipe),
    /// Smithing table transform recipe.
    SmithingTransform(SmithingTransformRecipe),
    /// Smithing table armor trim recipe.
    SmithingTrim(SmithingTrimRecipe),
    /// Brewing stand recipe.
    Brewing(BrewingRecipe),
    /// Crafting table transmute recipe.
    Transmute(TransmuteRecipe),
}

/// Recipe kind returned by inspection queries.
#[api(since = "0.3.0")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipeKind {
    Shaped,
    Shapeless,
    CookingSmelting,
    CookingBlasting,
    CookingSmoking,
    CookingCampfire,
    Stonecutting,
    SmithingTransform,
    SmithingTrim,
    Brewing,
    Transmute,
}

/// Metadata summary for a registered dynamic recipe.
#[api(since = "0.3.0")]
pub struct RecipeInfo {
    /// Recipe identifier (e.g., `"my_plugin:ruby_sword"`).
    pub id: String,
    /// Recipe type/station kind.
    pub kind: RecipeKind,
    /// Owning plugin name, or `None` for datapack/server recipes.
    pub owner: Option<String>,
    /// Optional recipe book group.
    pub group: Option<String>,
    /// Optional required permission node.
    pub permission: Option<String>,
    /// Output item stack snapshot, if the recipe produces a fixed output stack.
    pub output: Option<ItemStack>,
}

/// Validation errors returned when registering a recipe or custom fuel.
#[api(since = "0.3.0")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipeError {
    /// The recipe or fuel identifier is empty or malformed.
    InvalidId(String),
    /// A shaped recipe pattern has invalid dimensions, inconsistent rows, or missing keys.
    InvalidPattern(String),
    /// An ingredient is empty or references an unknown item or malformed tag key.
    InvalidIngredient(String),
    /// The output item stack is empty or invalid.
    InvalidOutput(String),
    /// The recipe book category is incompatible with the recipe type.
    InvalidCategory(String),
    /// Another recipe parameter (such as burn ticks, cooking time, experience, or trim pattern) is invalid.
    InvalidParameter(String),
}

/// Types of cooking stations.
#[api]
#[derive(Clone, Copy)]
pub enum CookingType {
    Smelting,
    Blasting,
    Smoking,
    Campfire,
}

/// Common interface for registering recipes.
#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct RecipeManager(pub Arc<pumpkin_core::server::RecipeManager>);

impl<'a> From<&'a Arc<pumpkin_core::server::RecipeManager>> for &'a RecipeManager {
    fn from(manager: &'a Arc<pumpkin_core::server::RecipeManager>) -> Self {
        ref_cast::RefCast::ref_cast(manager)
    }
}

fn with_registration(ctx: &HostContext<'_>, register: impl FnOnce() -> bool) -> bool {
    match ctx.plugin_context {
        Some(context) => context
            .upgrade()
            .is_some_and(|context| context.with_recipe_registration(register)),
        None => register(),
    }
}

fn update_recipes(ctx: &HostContext<'_>, update: impl FnOnce() -> bool) -> bool {
    if let Some(context) = ctx.plugin_context {
        return context.upgrade().is_some_and(|context| {
            if !context.with_recipe_registration(update) {
                return false;
            }
            context.sync_recipes();
            true
        });
    }
    if !update() {
        return false;
    }
    if let Some(server) = ctx.server {
        server.sync_dynamic_recipes_to_players();
    }
    true
}

impl RecipeManager {
    fn add_and_sync(&self, ctx: &HostContext<'_>, recipe: DynamicRecipe) -> bool {
        update_recipes(ctx, || {
            self.0
                .add_plugin_recipe(ctx.name.map(str::to_owned), recipe)
        })
    }
}

#[api(resource, mapped)]
impl RecipeManager {
    /// Registers any supported recipe type with host-side validation.
    #[api(since = "0.3.0")]
    pub async fn register(
        &self,
        ctx: &HostContext<'_>,
        id: String,
        recipe: Recipe,
    ) -> Result<(), RecipeError> {
        validate_resource_id(&id)?;
        let id = pumpkin_core::server::recipe::normalize_recipe_id(&id);
        let dynamic_recipe = match recipe {
            Recipe::Shaped(shaped) => build_validated_shaped(id, shaped).await?,
            Recipe::Shapeless(shapeless) => build_validated_shapeless(id, shapeless).await?,
            Recipe::Cooking(entry) => build_validated_cooking(id, entry).await?,
            Recipe::Stonecutting(stonecutting) => {
                build_validated_stonecutting(id, stonecutting).await?
            }
            Recipe::SmithingTransform(transform) => {
                build_validated_smithing_transform(id, transform).await?
            }
            Recipe::SmithingTrim(trim) => build_validated_smithing_trim(id, trim).await?,
            Recipe::Brewing(brewing) => build_validated_brewing(id, brewing).await?,
            Recipe::Transmute(transmute) => build_validated_transmute(id, transmute).await?,
        };

        if !self.add_and_sync(ctx, dynamic_recipe) {
            return Err(RecipeError::InvalidId(
                "recipe ID is in use or the plugin is unloading".to_string(),
            ));
        }
        Ok(())
    }

    /// Registers a shaped crafting recipe.
    pub async fn register_shaped(&self, ctx: &HostContext<'_>, id: String, recipe: ShapedRecipe) {
        let result = recipe_output(&recipe.output).await;

        let category = recipe
            .category
            .map_or(RecipeCategoryTypes::Misc, RecipeCategoryTypes::from);

        let owned_recipe = OwnedCraftingRecipe::Shaped {
            recipe_id: Some(id),
            category,
            group: recipe.group,
            show_notification: recipe.show_notification.unwrap_or(true),
            key: recipe
                .key
                .into_iter()
                .map(|(k, ing)| {
                    (
                        k.chars().next().unwrap_or(' '),
                        OwnedRecipeIngredient::from(ing),
                    )
                })
                .collect(),
            pattern: recipe.pattern,
            result,
            remainders: Vec::new(),
            permission: None,
        };

        self.add_and_sync(ctx, DynamicRecipe::Crafting(owned_recipe));
    }

    /// Registers a shapeless crafting recipe.
    pub async fn register_shapeless(
        &self,
        ctx: &HostContext<'_>,
        id: String,
        recipe: ShapelessRecipe,
    ) {
        let result = recipe_output(&recipe.output).await;

        let category = recipe
            .category
            .map_or(RecipeCategoryTypes::Misc, RecipeCategoryTypes::from);

        let owned_recipe = OwnedCraftingRecipe::Shapeless {
            recipe_id: Some(id),
            category,
            group: recipe.group,
            show_notification: true,
            ingredients: recipe
                .ingredients
                .into_iter()
                .map(OwnedRecipeIngredient::from)
                .collect(),
            result,
            remainders: Vec::new(),
            permission: None,
        };

        self.add_and_sync(ctx, DynamicRecipe::Crafting(owned_recipe));
    }

    /// Registers a cooking recipe.
    pub async fn register_cooking(
        &self,
        ctx: &HostContext<'_>,
        id: String,
        station_type: CookingType,
        recipe: CookingRecipe,
    ) {
        let result = recipe_output(&recipe.output).await;

        let category = recipe
            .category
            .map_or(RecipeCategoryTypes::Misc, RecipeCategoryTypes::from);

        let owned_cooking = OwnedCookingRecipe {
            recipe_id: id,
            category,
            group: recipe.group,
            ingredient: OwnedRecipeIngredient::from(recipe.ingredient),
            cooking_time: recipe.cooking_time as i32,
            experience: recipe.experience,
            result,
            permission: None,
        };

        let dynamic_recipe = match station_type {
            CookingType::Smelting => {
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(owned_cooking))
            }
            CookingType::Blasting => {
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Blasting(owned_cooking))
            }
            CookingType::Smoking => {
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Smoking(owned_cooking))
            }
            CookingType::Campfire => {
                DynamicRecipe::Cooking(OwnedCookingRecipeType::CampfireCooking(owned_cooking))
            }
        };

        self.add_and_sync(ctx, dynamic_recipe);
    }

    /// Removes a dynamic recipe registered by this plugin.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn remove_recipe(&self, ctx: &HostContext<'_>, id: &str) -> bool {
        update_recipes(ctx, || self.0.remove_plugin_recipe(ctx.name, id))
    }

    /// Registers a custom furnace fuel owned by this plugin.
    #[api(since = "0.3.0")]
    pub async fn register_fuel(
        &self,
        ctx: &HostContext<'_>,
        id: String,
        ingredient: RecipeIngredient,
        burn_ticks: u32,
    ) -> Result<(), RecipeError> {
        validate_resource_id(&id)?;
        let ingredient = resolve_recipe_ingredient(ingredient).await?;
        if burn_ticks == 0 || burn_ticks > u32::from(u16::MAX) {
            return Err(RecipeError::InvalidParameter(format!(
                "burn_ticks must be in 1..={}, got {burn_ticks}",
                u16::MAX
            )));
        }
        let fuel = DynamicFuel {
            id,
            ingredient,
            burn_ticks,
        };
        if !with_registration(ctx, || {
            self.0.add_plugin_fuel(ctx.name.map(str::to_owned), fuel);
            true
        }) {
            return Err(RecipeError::InvalidParameter(
                "plugin is unloading".to_string(),
            ));
        }
        Ok(())
    }

    /// Removes a custom furnace fuel registered by this plugin.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn remove_fuel(&self, ctx: &HostContext<'_>, id: &str) -> bool {
        with_registration(ctx, || self.0.remove_plugin_fuel(ctx.name, id))
    }

    /// Looks up metadata for a registered dynamic recipe by its ID.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn get_recipe(&self, id: &str) -> Option<RecipeInfo> {
        self.0.get_recipe_info(id).map(RecipeInfo::from)
    }

    /// Returns all registered dynamic recipes whose output item matches `item`.
    #[api(since = "0.3.0")]
    #[must_use]
    pub async fn get_recipes_for(&self, item: &ItemStack) -> Vec<RecipeInfo> {
        let stack = item.lock().await;
        if stack.is_empty() {
            return Vec::new();
        }
        let target_item = stack.item;
        drop(stack);
        self.0
            .get_recipes_for(target_item)
            .into_iter()
            .map(RecipeInfo::from)
            .collect()
    }

    /// Lists all registered dynamic recipes (datapack and plugin).
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn list_recipes(&self) -> Vec<RecipeInfo> {
        self.0
            .list_recipes()
            .into_iter()
            .map(RecipeInfo::from)
            .collect()
    }

    /// Disables a static vanilla recipe by ID (normalized to `"minecraft:<path>"`).
    ///
    /// Returns `true` if the recipe is a known vanilla recipe and was newly disabled.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn disable_vanilla_recipe(&self, ctx: &HostContext<'_>, id: &str) -> bool {
        update_recipes(ctx, || self.0.disable_vanilla_recipe(id))
    }

    /// Re-enables a previously disabled static vanilla recipe by ID.
    ///
    /// Returns `true` if the recipe's disabled state changed.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn enable_vanilla_recipe(&self, ctx: &HostContext<'_>, id: &str) -> bool {
        update_recipes(ctx, || self.0.enable_vanilla_recipe(id))
    }

    /// Returns whether the static vanilla recipe identified by `id` is currently disabled.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn is_vanilla_recipe_disabled(&self, id: &str) -> bool {
        self.0.is_vanilla_recipe_disabled(id)
    }

    /// Disables all vanilla recipes and clears all dynamic recipes and custom fuels.
    #[api(since = "0.3.0")]
    pub fn clear_recipes(&self, ctx: &HostContext<'_>) {
        update_recipes(ctx, || {
            self.0.clear_all_recipes();
            true
        });
    }

    /// Re-enables all vanilla recipes and reloads datapack recipes.
    #[api(blocking, since = "0.3.0")]
    pub fn reset_recipes(&self, ctx: &HostContext<'_>) {
        update_recipes(ctx, || {
            self.0.reset_vanilla_recipes();
            true
        });
    }
}

fn normalize_permission(permission: Option<String>) -> Option<String> {
    permission.and_then(|p| {
        let trimmed = p.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

async fn recipe_output(stack: &ItemStack) -> OwnedRecipeResult {
    let stack = stack.lock().await;
    OwnedRecipeResult::from_stack(stack.clone())
}

async fn validated_recipe_output(stack: &ItemStack) -> Result<OwnedRecipeResult, RecipeError> {
    let result = recipe_output(stack).await;
    let built = result.to_item_stack();
    if built.is_empty() || built.item_count == 0 {
        return Err(RecipeError::InvalidOutput(
            "recipe output item stack cannot be empty".to_string(),
        ));
    }
    Ok(result)
}

fn validate_resource_id(id: &str) -> Result<(), RecipeError> {
    if id.is_empty() {
        return Err(RecipeError::InvalidId(
            "recipe identifier cannot be empty".to_string(),
        ));
    }
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    if namespace.is_empty()
        || path.is_empty()
        || !Identifier::is_valid_namespace(namespace)
        || !Identifier::is_valid_path(path)
    {
        return Err(RecipeError::InvalidId(format!(
            "recipe identifier '{id}' is not a valid resource key"
        )));
    }
    Ok(())
}

const MAX_ONE_OF_INGREDIENTS: usize = 64;

fn validate_item_key(key: &str) -> Result<String, RecipeError> {
    if key.is_empty() {
        return Err(RecipeError::InvalidIngredient(
            "item key cannot be empty".to_string(),
        ));
    }
    let Some(item) = Item::from_registry_key(key).filter(|item| item.id != Item::AIR.id) else {
        return Err(RecipeError::InvalidIngredient(format!(
            "unknown item key '{key}'"
        )));
    };
    Ok(format!("minecraft:{}", item.registry_key))
}

async fn resolve_recipe_ingredient(
    ing: RecipeIngredient,
) -> Result<OwnedRecipeIngredient, RecipeError> {
    match ing {
        RecipeIngredient::Item(id) => {
            let normalized = validate_item_key(&id)?;
            Ok(OwnedRecipeIngredient::Simple(normalized))
        }
        RecipeIngredient::Tag(tag) => {
            let trimmed = tag.strip_prefix('#').unwrap_or(&tag);
            validate_resource_id(trimmed)
                .map_err(|_| RecipeError::InvalidIngredient(format!("invalid tag key '{tag}'")))?;
            Ok(OwnedRecipeIngredient::Tagged(tag))
        }
        RecipeIngredient::OneOf(items) => {
            if items.is_empty() || items.len() > MAX_ONE_OF_INGREDIENTS {
                return Err(RecipeError::InvalidIngredient(format!(
                    "one-of ingredient must contain 1..={MAX_ONE_OF_INGREDIENTS} items, got {}",
                    items.len()
                )));
            }
            let mut normalized = Vec::with_capacity(items.len());
            for id in &items {
                normalized.push(validate_item_key(id)?);
            }
            Ok(OwnedRecipeIngredient::OneOf(normalized))
        }
        RecipeIngredient::Exact(stack) => {
            let cloned = stack.lock().await.clone();
            if cloned.is_empty() {
                return Err(RecipeError::InvalidIngredient(
                    "exact ingredient item stack cannot be empty".to_string(),
                ));
            }
            Ok(OwnedRecipeIngredient::Exact(cloned))
        }
        RecipeIngredient::ExactOneOf(stacks) => {
            if stacks.is_empty() || stacks.len() > MAX_ONE_OF_INGREDIENTS {
                return Err(RecipeError::InvalidIngredient(format!(
                    "exact-one-of ingredient must contain 1..={MAX_ONE_OF_INGREDIENTS} item stacks, got {}",
                    stacks.len()
                )));
            }
            let mut resolved = Vec::with_capacity(stacks.len());
            for stack in stacks {
                let cloned = stack.lock().await.clone();
                if cloned.is_empty() {
                    return Err(RecipeError::InvalidIngredient(
                        "exact-one-of ingredient cannot contain an empty item stack".to_string(),
                    ));
                }
                resolved.push(cloned);
            }
            Ok(OwnedRecipeIngredient::ExactOneOf(resolved))
        }
        RecipeIngredient::CustomData(cd) => {
            let item = validate_item_key(&cd.item)?;
            if cd.key.trim().is_empty() {
                return Err(RecipeError::InvalidIngredient(
                    "custom-data ingredient key cannot be empty".to_string(),
                ));
            }
            Ok(OwnedRecipeIngredient::CustomData {
                item,
                key: cd.key,
                value: cd.value,
            })
        }
    }
}

async fn resolve_crafting_remainder(
    remainder: Option<CraftingRemainder>,
) -> Result<Option<OwnedCraftingRemainder>, RecipeError> {
    let Some(remainder) = remainder else {
        return Ok(None);
    };
    match remainder {
        CraftingRemainder::Item(stack) => {
            let cloned = stack.lock().await.clone();
            if cloned.is_empty() {
                return Err(RecipeError::InvalidParameter(
                    "crafting remainder item stack cannot be empty; use consume instead"
                        .to_string(),
                ));
            }
            Ok(Some(OwnedCraftingRemainder::Item(cloned)))
        }
        CraftingRemainder::Damage(amount) => {
            if amount == 0 {
                return Err(RecipeError::InvalidParameter(
                    "damage-on-craft amount must be at least 1".to_string(),
                ));
            }
            Ok(Some(OwnedCraftingRemainder::Damage(amount)))
        }
        CraftingRemainder::Consume => Ok(Some(OwnedCraftingRemainder::Consume)),
    }
}

fn validate_crafting_category(
    category: Option<RecipeCategory>,
) -> Result<RecipeCategoryTypes, RecipeError> {
    match category {
        None => Ok(RecipeCategoryTypes::Misc),
        Some(
            cat @ (RecipeCategory::Building
            | RecipeCategory::Redstone
            | RecipeCategory::Equipment
            | RecipeCategory::Misc),
        ) => Ok(RecipeCategoryTypes::from(cat)),
        Some(RecipeCategory::Food | RecipeCategory::Blocks) => Err(RecipeError::InvalidCategory(
            "crafting recipes only support building, redstone, equipment, or misc categories"
                .to_string(),
        )),
    }
}

fn validate_cooking_category(
    category: Option<RecipeCategory>,
) -> Result<RecipeCategoryTypes, RecipeError> {
    match category {
        None => Ok(RecipeCategoryTypes::Misc),
        Some(cat @ (RecipeCategory::Food | RecipeCategory::Blocks | RecipeCategory::Misc)) => {
            Ok(RecipeCategoryTypes::from(cat))
        }
        Some(RecipeCategory::Building | RecipeCategory::Redstone | RecipeCategory::Equipment) => {
            Err(RecipeError::InvalidCategory(
                "cooking recipes only support food, blocks, or misc categories".to_string(),
            ))
        }
    }
}

async fn build_validated_shaped(
    id: String,
    recipe: ShapedCraftingRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    if recipe.pattern.is_empty() || recipe.pattern.len() > 3 {
        return Err(RecipeError::InvalidPattern(format!(
            "shaped pattern height must be in 1..=3, got {}",
            recipe.pattern.len()
        )));
    }
    let width = recipe.pattern[0].chars().count();
    if width == 0 || width > 3 {
        return Err(RecipeError::InvalidPattern(format!(
            "shaped pattern width must be in 1..=3, got {width}"
        )));
    }
    for row in &recipe.pattern {
        let row_width = row.chars().count();
        if row_width != width {
            return Err(RecipeError::InvalidPattern(format!(
                "inconsistent row width in shaped pattern (expected {width}, found {row_width})"
            )));
        }
    }
    if recipe
        .pattern
        .iter()
        .all(|row| row.trim_matches(' ').is_empty())
    {
        return Err(RecipeError::InvalidPattern(
            "shaped pattern must contain at least one ingredient".to_string(),
        ));
    }

    let mut key_chars = HashSet::new();
    let mut owned_keys = Vec::with_capacity(recipe.key.len());
    let mut remainders = Vec::new();
    for (k, entry) in recipe.key {
        let mut chars = k.chars();
        let Some(ch) = chars.next() else {
            return Err(RecipeError::InvalidPattern(
                "shaped key symbol cannot be empty".to_string(),
            ));
        };
        if chars.next().is_some() || !ch.is_ascii() || ch.is_ascii_whitespace() {
            return Err(RecipeError::InvalidPattern(format!(
                "shaped key symbol '{k}' must be a single non-whitespace ASCII character"
            )));
        }
        if !key_chars.insert(ch) {
            return Err(RecipeError::InvalidPattern(format!(
                "duplicate shaped key symbol '{ch}'"
            )));
        }
        let owned_ing = resolve_recipe_ingredient(entry.ingredient).await?;
        if let Some(rem) = resolve_crafting_remainder(entry.remainder).await? {
            remainders.push((ch, rem));
        }
        owned_keys.push((ch, owned_ing));
    }

    for row in &recipe.pattern {
        for ch in row.chars() {
            if ch != ' ' && !key_chars.contains(&ch) {
                return Err(RecipeError::InvalidPattern(format!(
                    "pattern references undefined key '{ch}'"
                )));
            }
        }
    }

    let trimmed_pattern = trim_shaped_pattern(&recipe.pattern)?;
    let category = validate_crafting_category(recipe.category)?;
    let result = validated_recipe_output(&recipe.output).await?;

    Ok(DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped {
        recipe_id: Some(id),
        category,
        group: recipe.group,
        show_notification: recipe.show_notification.unwrap_or(true),
        key: owned_keys,
        pattern: trimmed_pattern,
        result,
        remainders,
        permission: normalize_permission(recipe.permission),
    }))
}

fn trim_shaped_pattern(pattern: &[String]) -> Result<Vec<String>, RecipeError> {
    let mut min_row = usize::MAX;
    let mut max_row = 0usize;
    let mut min_col = usize::MAX;
    let mut max_col = 0usize;
    for (r, row) in pattern.iter().enumerate() {
        for (c, ch) in row.chars().enumerate() {
            if ch != ' ' {
                min_row = min_row.min(r);
                max_row = max_row.max(r);
                min_col = min_col.min(c);
                max_col = max_col.max(c);
            }
        }
    }
    if min_row == usize::MAX {
        return Err(RecipeError::InvalidPattern(
            "shaped pattern cannot contain only spaces".to_string(),
        ));
    }
    let width = max_col - min_col + 1;
    let mut trimmed = Vec::with_capacity(max_row - min_row + 1);
    for row in &pattern[min_row..=max_row] {
        let chars: Vec<char> = row.chars().collect();
        let mut line = String::with_capacity(width);
        for c in min_col..=max_col {
            line.push(chars.get(c).copied().unwrap_or(' '));
        }
        trimmed.push(line);
    }
    Ok(trimmed)
}

async fn build_validated_shapeless(
    id: String,
    recipe: ShapelessCraftingRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    if recipe.ingredients.is_empty() || recipe.ingredients.len() > 9 {
        return Err(RecipeError::InvalidIngredient(format!(
            "shapeless recipe must have 1..=9 ingredients, got {}",
            recipe.ingredients.len()
        )));
    }
    let mut owned_ingredients = Vec::with_capacity(recipe.ingredients.len());
    let mut remainders = Vec::with_capacity(recipe.ingredients.len());
    let mut has_any_remainder = false;
    for entry in recipe.ingredients {
        owned_ingredients.push(resolve_recipe_ingredient(entry.ingredient).await?);
        let rem = resolve_crafting_remainder(entry.remainder).await?;
        has_any_remainder |= rem.is_some();
        remainders.push(rem);
    }
    if !has_any_remainder {
        remainders.clear();
    }
    let category = validate_crafting_category(recipe.category)?;
    let result = validated_recipe_output(&recipe.output).await?;

    Ok(DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
        recipe_id: Some(id),
        category,
        group: recipe.group,
        show_notification: recipe.show_notification.unwrap_or(true),
        ingredients: owned_ingredients,
        result,
        remainders,
        permission: normalize_permission(recipe.permission),
    }))
}

async fn build_validated_cooking(
    id: String,
    entry: CookingRecipeEntry,
) -> Result<DynamicRecipe, RecipeError> {
    let ingredient = resolve_recipe_ingredient(entry.ingredient).await?;
    if entry.cooking_time == 0 || entry.cooking_time > u32::from(u16::MAX) {
        return Err(RecipeError::InvalidParameter(format!(
            "cooking_time must be in 1..={}, got {}",
            u16::MAX,
            entry.cooking_time
        )));
    }
    if !entry.experience.is_finite() || entry.experience < 0.0 {
        return Err(RecipeError::InvalidParameter(format!(
            "experience must be finite and non-negative, got {}",
            entry.experience
        )));
    }
    let category = validate_cooking_category(entry.category)?;
    let result = validated_recipe_output(&entry.output).await?;

    let owned = OwnedCookingRecipe {
        recipe_id: id,
        category,
        group: entry.group,
        ingredient,
        cooking_time: entry.cooking_time as i32,
        experience: entry.experience,
        result,
        permission: normalize_permission(entry.permission),
    };
    Ok(DynamicRecipe::Cooking(match entry.station {
        CookingType::Smelting => OwnedCookingRecipeType::Smelting(owned),
        CookingType::Blasting => OwnedCookingRecipeType::Blasting(owned),
        CookingType::Smoking => OwnedCookingRecipeType::Smoking(owned),
        CookingType::Campfire => OwnedCookingRecipeType::CampfireCooking(owned),
    }))
}

async fn build_validated_stonecutting(
    id: String,
    recipe: StonecuttingRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    let ingredient = resolve_recipe_ingredient(recipe.ingredient).await?;
    let result = validated_recipe_output(&recipe.output).await?;
    Ok(DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
        recipe_id: id,
        group: recipe.group,
        ingredient,
        result,
        permission: normalize_permission(recipe.permission),
    }))
}

async fn build_validated_smithing_transform(
    id: String,
    recipe: SmithingTransformRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    let template = resolve_recipe_ingredient(recipe.template).await?;
    let base = resolve_recipe_ingredient(recipe.base).await?;
    let addition = resolve_recipe_ingredient(recipe.addition).await?;
    let result = validated_recipe_output(&recipe.output).await?;
    Ok(DynamicRecipe::SmithingTransform(
        OwnedSmithingTransformRecipe {
            recipe_id: id,
            template,
            base,
            addition,
            result,
            permission: normalize_permission(recipe.permission),
        },
    ))
}

async fn build_validated_smithing_trim(
    id: String,
    recipe: SmithingTrimRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    let template = resolve_recipe_ingredient(recipe.template).await?;
    let base = resolve_recipe_ingredient(recipe.base).await?;
    let addition = resolve_recipe_ingredient(recipe.addition).await?;
    validate_resource_id(&recipe.pattern).map_err(|_| {
        RecipeError::InvalidParameter(format!("invalid trim pattern '{}'", recipe.pattern))
    })?;
    let pattern_key = recipe
        .pattern
        .strip_prefix("minecraft:")
        .unwrap_or(&recipe.pattern);
    if pumpkin_data::trim_pattern::TrimPattern::from_name(pattern_key).is_none() {
        return Err(RecipeError::InvalidParameter(format!(
            "unknown trim pattern '{}'",
            recipe.pattern
        )));
    }
    Ok(DynamicRecipe::SmithingTrim(OwnedSmithingTrimRecipe {
        recipe_id: id,
        template,
        base,
        addition,
        pattern: recipe.pattern,
        permission: normalize_permission(recipe.permission),
    }))
}

fn potion_key(name: &str) -> Option<String> {
    let potion = OwnedBrewingRecipe::potion(name)?;
    Some(format!("minecraft:{}", potion.name))
}

async fn build_validated_brewing(
    id: String,
    recipe: BrewingRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    let input_item = validate_item_key(&recipe.input_item)?;
    let reagent = resolve_recipe_ingredient(recipe.reagent).await?;
    let output_item = validate_item_key(&recipe.output_item).map_err(|_| {
        RecipeError::InvalidOutput(format!("unknown output item '{}'", recipe.output_item))
    })?;
    let input_potion = recipe
        .input_potion
        .as_deref()
        .map(|name| {
            potion_key(name).ok_or_else(|| {
                RecipeError::InvalidIngredient(format!("unknown input potion '{name}'"))
            })
        })
        .transpose()?;
    let output_potion = recipe
        .output_potion
        .as_deref()
        .map(|name| {
            potion_key(name).ok_or_else(|| {
                RecipeError::InvalidOutput(format!("unknown output potion '{name}'"))
            })
        })
        .transpose()?;
    Ok(DynamicRecipe::Brewing(OwnedBrewingRecipe {
        recipe_id: id,
        input_item,
        input_potion,
        reagent,
        output_item,
        output_potion,
        permission: normalize_permission(recipe.permission),
    }))
}

async fn build_validated_transmute(
    id: String,
    recipe: TransmuteRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    let input = resolve_recipe_ingredient(recipe.input).await?;
    let material = resolve_recipe_ingredient(recipe.material).await?;
    let category = validate_crafting_category(recipe.category)?;
    let result = validated_recipe_output(&recipe.output).await?;
    Ok(DynamicRecipe::Crafting(OwnedCraftingRecipe::Transmute {
        recipe_id: Some(id),
        category,
        group: recipe.group,
        input,
        material,
        result,
        permission: normalize_permission(recipe.permission),
    }))
}

impl From<RecipeCategory> for RecipeCategoryTypes {
    fn from(cat: RecipeCategory) -> Self {
        match cat {
            RecipeCategory::Building => Self::Building,
            RecipeCategory::Redstone => Self::Restone,
            RecipeCategory::Equipment => Self::Equipment,
            RecipeCategory::Misc => Self::Misc,
            RecipeCategory::Food => Self::Food,
            RecipeCategory::Blocks => Self::Blocks,
        }
    }
}

impl From<Ingredient> for OwnedRecipeIngredient {
    fn from(ing: Ingredient) -> Self {
        match ing {
            Ingredient::Item(id) => Self::Simple(id),
            Ingredient::Tag(tag) => Self::Tagged(tag),
            Ingredient::OneOf(items) => Self::OneOf(items),
        }
    }
}

impl From<DynamicRecipeKind> for RecipeKind {
    fn from(kind: DynamicRecipeKind) -> Self {
        match kind {
            DynamicRecipeKind::Shaped => Self::Shaped,
            DynamicRecipeKind::Shapeless => Self::Shapeless,
            DynamicRecipeKind::CookingSmelting => Self::CookingSmelting,
            DynamicRecipeKind::CookingBlasting => Self::CookingBlasting,
            DynamicRecipeKind::CookingSmoking => Self::CookingSmoking,
            DynamicRecipeKind::CookingCampfire => Self::CookingCampfire,
            DynamicRecipeKind::Stonecutting => Self::Stonecutting,
            DynamicRecipeKind::SmithingTransform => Self::SmithingTransform,
            DynamicRecipeKind::SmithingTrim => Self::SmithingTrim,
            DynamicRecipeKind::Brewing => Self::Brewing,
            DynamicRecipeKind::Transmute => Self::Transmute,
        }
    }
}

impl From<DynamicRecipeInfo> for RecipeInfo {
    fn from(info: DynamicRecipeInfo) -> Self {
        Self {
            id: info.id,
            kind: info.kind.into(),
            owner: info.owner,
            group: info.group,
            permission: info.permission,
            output: info.output.map(|stack| Arc::new(Mutex::new(stack))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item_stack::ItemStack as CoreItemStack;

    fn shared_stack(stack: CoreItemStack) -> ItemStack {
        Arc::new(Mutex::new(stack))
    }

    #[tokio::test]
    #[expect(clippy::too_many_lines)]
    async fn unified_register_validates_id_pattern_output_category_and_fuel() {
        let manager = RecipeManager(Arc::new(pumpkin_core::server::RecipeManager::new()));
        let ctx = HostContext {
            server: None,
            name: Some("test_plugin"),
            plugin_context: None,
            commands: None,
            task_owner: None,
            goal_callbacks: None,
            generators: None,
            cache_dir: None,
            permissions: &[],
        };

        // Invalid ID
        assert!(matches!(
            manager
                .register(
                    &ctx,
                    "Bad ID!".to_string(),
                    Recipe::Stonecutting(StonecuttingRecipe {
                        ingredient: RecipeIngredient::Item("minecraft:stone".to_string()),
                        output: shared_stack(CoreItemStack::new(1, &Item::DIAMOND)),
                        group: None,
                        permission: None,
                    }),
                )
                .await,
            Err(RecipeError::InvalidId(_))
        ));

        // Empty output
        assert!(matches!(
            manager
                .register(
                    &ctx,
                    "test:empty_out".to_string(),
                    Recipe::Stonecutting(StonecuttingRecipe {
                        ingredient: RecipeIngredient::Item("minecraft:stone".to_string()),
                        output: shared_stack(CoreItemStack::EMPTY.clone()),
                        group: None,
                        permission: None,
                    }),
                )
                .await,
            Err(RecipeError::InvalidOutput(_))
        ));

        // Missing shaped key
        assert!(matches!(
            manager
                .register(
                    &ctx,
                    "test:bad_pattern".to_string(),
                    Recipe::Shaped(ShapedCraftingRecipe {
                        pattern: vec!["XY".to_string()],
                        key: vec![(
                            "X".to_string(),
                            CraftingIngredient {
                                ingredient: RecipeIngredient::Item("minecraft:stick".to_string()),
                                remainder: None,
                            },
                        )],
                        output: shared_stack(CoreItemStack::new(1, &Item::DIAMOND)),
                        group: None,
                        category: None,
                        show_notification: None,
                        permission: None,
                    }),
                )
                .await,
            Err(RecipeError::InvalidPattern(_))
        ));

        // Incompatible crafting category (Food)
        assert!(matches!(
            manager
                .register(
                    &ctx,
                    "test:bad_category".to_string(),
                    Recipe::Shapeless(ShapelessCraftingRecipe {
                        ingredients: vec![CraftingIngredient {
                            ingredient: RecipeIngredient::Item("minecraft:stick".to_string()),
                            remainder: None,
                        }],
                        output: shared_stack(CoreItemStack::new(1, &Item::DIAMOND)),
                        group: None,
                        category: Some(RecipeCategory::Food),
                        show_notification: Some(false),
                        permission: None,
                    }),
                )
                .await,
            Err(RecipeError::InvalidCategory(_))
        ));

        // Invalid fuel burn ticks (0)
        assert!(matches!(
            manager
                .register_fuel(
                    &ctx,
                    "test:zero_fuel".to_string(),
                    RecipeIngredient::Item("minecraft:emerald".to_string()),
                    0,
                )
                .await,
            Err(RecipeError::InvalidParameter(_))
        ));

        // Valid fuel succeeds and can be removed
        assert!(
            manager
                .register_fuel(
                    &ctx,
                    "test:emerald_fuel".to_string(),
                    RecipeIngredient::Item("minecraft:emerald".to_string()),
                    1600,
                )
                .await
                .is_ok()
        );
        assert_eq!(manager.0.get_fuel_burn_ticks(&Item::EMERALD), Some(1600));
        assert!(manager.remove_fuel(&ctx, "test:emerald_fuel"));
        assert_eq!(manager.0.get_fuel_burn_ticks(&Item::EMERALD), None);
    }

    #[tokio::test]
    async fn recipe_query_and_inspection_host_api() -> Result<(), &'static str> {
        let manager = RecipeManager(Arc::new(pumpkin_core::server::RecipeManager::new()));
        let ctx = HostContext {
            server: None,
            name: Some("test_plugin"),
            plugin_context: None,
            commands: None,
            task_owner: None,
            goal_callbacks: None,
            generators: None,
            cache_dir: None,
            permissions: &[],
        };

        assert!(
            manager
                .register(
                    &ctx,
                    "test:custom_gem".to_string(),
                    Recipe::Stonecutting(StonecuttingRecipe {
                        ingredient: RecipeIngredient::CustomData(CustomDataIngredient {
                            item: "minecraft:stone".to_string(),
                            key: "test:ore".to_string(),
                            value: Some("gem".to_string()),
                        }),
                        output: shared_stack(CoreItemStack::new(1, &Item::EMERALD)),
                        group: Some("gems".to_string()),
                        permission: Some("test.cut_gem".to_string()),
                    }),
                )
                .await
                .is_ok()
        );
        let info = manager.get_recipe("test:custom_gem");
        assert!(info.is_some());
        if let Some(info) = info {
            assert_eq!(info.kind, RecipeKind::Stonecutting);
            assert_eq!(info.owner.as_deref(), Some("test_plugin"));
            assert_eq!(info.permission.as_deref(), Some("test.cut_gem"));
        }
        assert_eq!(
            manager
                .get_recipes_for(&shared_stack(CoreItemStack::new(1, &Item::EMERALD)))
                .await
                .len(),
            1
        );
        assert_eq!(manager.list_recipes().len(), 1);

        let brewing = |output_potion| {
            Recipe::Brewing(BrewingRecipe {
                input_item: "potion".to_string(),
                input_potion: None,
                reagent: RecipeIngredient::Item("diamond".to_string()),
                output_item: "splash_potion".to_string(),
                output_potion,
                permission: None,
            })
        };
        let id = "test:change_bottle";
        assert!(matches!(
            manager
                .register(&ctx, id.to_string(), brewing(Some("missing".to_string())))
                .await,
            Err(RecipeError::InvalidOutput(_))
        ));
        assert!(manager.get_recipe(id).is_none());
        assert!(
            manager
                .register(&ctx, id.to_string(), brewing(None))
                .await
                .is_ok()
        );
        let bottle = shared_stack(CoreItemStack::new(1, &Item::SPLASH_POTION));
        let matches = manager.get_recipes_for(&bottle).await;
        assert_eq!(matches.first().map(|recipe| recipe.id.as_str()), Some(id));
        assert!(
            manager
                .get_recipe(id)
                .is_some_and(|info| info.output.is_none())
        );

        let fixed = "test:brew_swiftness";
        assert!(
            manager
                .register(&ctx, fixed.to_string(), brewing(Some("swiftness".into())))
                .await
                .is_ok()
        );
        let output = manager
            .get_recipe(fixed)
            .and_then(|info| info.output)
            .ok_or("missing fixed brewing output")?;
        assert_eq!(
            output
                .lock()
                .await
                .get_data_component::<pumpkin_data::data_component_impl::PotionContentsImpl>()
                .and_then(|contents| contents.potion_id),
            Some(i32::from(pumpkin_data::potion::Potion::SWIFTNESS.id))
        );
        Ok(())
    }
}
