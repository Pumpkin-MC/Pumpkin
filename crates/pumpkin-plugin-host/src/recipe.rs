use crate::HostContext;
use pumpkin_data::item::Item;
use pumpkin_data::recipes::RecipeCategoryTypes;
use pumpkin_macros::api;
use pumpkin_protocol::codec::recipe::{
    DynamicFuel, DynamicRecipe, OwnedBrewingRecipe, OwnedCookingRecipe, OwnedCookingRecipeType,
    OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult, OwnedSmithingTransformRecipe,
    OwnedSmithingTrimRecipe, OwnedStonecutterRecipe,
};
use std::collections::HashSet;
use std::sync::Arc;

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

/// Represents an ingredient in a recipe.
#[api]
pub enum Ingredient {
    /// A specific item (e.g. "minecraft:diamond").
    Item(String),
    /// A tag group of items (e.g., "minecraft:logs").
    Tag(String),
    /// One of multiple specific items.
    OneOf(Vec<String>),
}

/// Represents a shaped crafting recipe.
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

/// Represents a shapeless crafting recipe.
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

/// Represents a shapeless crafting recipe with v0.3 options (`show-notification`).
#[api(since = "0.3.0")]
pub struct ShapelessCraftingRecipe {
    /// The list of ingredients required.
    pub ingredients: Vec<Ingredient>,
    /// The resulting item stack.
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
    /// Whether to show a toast notification when the recipe is unlocked.
    pub show_notification: Option<bool>,
}

/// Represents a cooking recipe (Smelting, Blasting, Smoking, Campfire).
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

/// Cooking recipe paired with its station type for the unified `recipe` variant.
#[api(since = "0.3.0")]
pub struct CookingRecipeEntry {
    /// The cooking station type.
    pub station: CookingType,
    /// The cooking recipe definition.
    pub recipe: CookingRecipe,
}

/// Represents a stonecutting recipe.
#[api(since = "0.3.0")]
pub struct StonecuttingRecipe {
    /// The input ingredient placed in the stonecutter.
    pub ingredient: Ingredient,
    /// The resulting item stack (preserving full data components).
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
}

/// Represents a smithing transform recipe (e.g. upgrading diamond gear to netherite).
#[api(since = "0.3.0")]
pub struct SmithingTransformRecipe {
    /// The smithing template ingredient.
    pub template: Ingredient,
    /// The base item ingredient whose components are preserved onto the output.
    pub base: Ingredient,
    /// The addition material ingredient.
    pub addition: Ingredient,
    /// The resulting item stack.
    pub output: ItemStack,
}

/// Represents a smithing armor trim recipe.
#[api(since = "0.3.0")]
pub struct SmithingTrimRecipe {
    /// The trim template ingredient.
    pub template: Ingredient,
    /// The trimmable base item ingredient.
    pub base: Ingredient,
    /// The trim material ingredient.
    pub addition: Ingredient,
    /// The trim pattern resource key (e.g., `"minecraft:coast"`).
    pub pattern: String,
}

/// Represents a brewing stand recipe.
#[api(since = "0.3.0")]
pub struct BrewingRecipe {
    /// Input bottle/item registry key (e.g., `"minecraft:potion"`).
    pub input_item: String,
    /// Optional required input potion type (e.g., `"minecraft:awkward"`).
    pub input_potion: Option<String>,
    /// Reagent item registry key (e.g., `"minecraft:sugar"`).
    pub reagent: String,
    /// Output item registry key (e.g., `"minecraft:potion"`).
    pub output_item: String,
    /// Optional output potion type (e.g., `"minecraft:swiftness"`).
    pub output_potion: Option<String>,
}

/// Represents a crafting transmute recipe that preserves the input stack's data components
/// while transforming its item type (e.g. dyeing a shulker box or bundle).
#[api(since = "0.3.0")]
pub struct TransmuteRecipe {
    /// The primary input item whose data components are preserved.
    pub input: Ingredient,
    /// The catalyst/material ingredient.
    pub material: Ingredient,
    /// The resulting item stack (item type, count, and optional extra component patches).
    pub output: ItemStack,
    /// The recipe group (optional).
    pub group: Option<String>,
    /// The recipe category in the recipe book.
    pub category: Option<RecipeCategory>,
}

/// Unified recipe variant for v0.3 registration.
#[api(since = "0.3.0")]
pub enum Recipe {
    /// Shaped crafting table recipe.
    Shaped(ShapedRecipe),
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
        let dynamic_recipe = match recipe {
            Recipe::Shaped(shaped) => build_validated_shaped(id, shaped).await?,
            Recipe::Shapeless(shapeless) => build_validated_shapeless(id, shapeless).await?,
            Recipe::Cooking(entry) => {
                build_validated_cooking(id, entry.station, entry.recipe).await?
            }
            Recipe::Stonecutting(stonecutting) => {
                build_validated_stonecutting(id, stonecutting).await?
            }
            Recipe::SmithingTransform(transform) => {
                build_validated_smithing_transform(id, transform).await?
            }
            Recipe::SmithingTrim(trim) => build_validated_smithing_trim(id, trim)?,
            Recipe::Brewing(brewing) => build_validated_brewing(id, brewing)?,
            Recipe::Transmute(transmute) => build_validated_transmute(id, transmute).await?,
        };

        self.0
            .add_plugin_recipe(ctx.name.map(str::to_owned), dynamic_recipe);
        if let Some(server) = ctx.server {
            server.sync_dynamic_recipes_to_players();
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
        };

        self.0.add_plugin_recipe(
            ctx.name.map(str::to_owned),
            DynamicRecipe::Crafting(owned_recipe),
        );
        if let Some(server) = ctx.server {
            server.sync_dynamic_recipes_to_players();
        }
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
        };

        self.0.add_plugin_recipe(
            ctx.name.map(str::to_owned),
            DynamicRecipe::Crafting(owned_recipe),
        );
        if let Some(server) = ctx.server {
            server.sync_dynamic_recipes_to_players();
        }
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

        self.0
            .add_plugin_recipe(ctx.name.map(str::to_owned), dynamic_recipe);
        if let Some(server) = ctx.server {
            server.sync_dynamic_recipes_to_players();
        }
    }

    /// Registers a stonecutting recipe.
    #[api(since = "0.3.0")]
    pub async fn register_stonecutting(
        &self,
        ctx: &HostContext<'_>,
        id: String,
        recipe: StonecuttingRecipe,
    ) {
        let result = recipe_output(&recipe.output).await;
        let owned_recipe = OwnedStonecutterRecipe {
            recipe_id: id,
            group: recipe.group,
            ingredient: OwnedRecipeIngredient::from(recipe.ingredient),
            result,
        };
        self.0.add_plugin_recipe(
            ctx.name.map(str::to_owned),
            DynamicRecipe::Stonecutting(owned_recipe),
        );
        if let Some(server) = ctx.server {
            server.sync_dynamic_recipes_to_players();
        }
    }

    /// Removes a dynamic recipe registered by this plugin.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn remove_recipe(&self, ctx: &HostContext<'_>, id: &str) -> bool {
        let removed = self.0.remove_plugin_recipe(ctx.name, id);
        if removed && let Some(server) = ctx.server {
            server.sync_dynamic_recipes_to_players();
        }
        removed
    }

    /// Registers a custom furnace fuel owned by this plugin.
    #[api(since = "0.3.0")]
    pub fn register_fuel(
        &self,
        ctx: &HostContext<'_>,
        id: String,
        ingredient: Ingredient,
        burn_ticks: u32,
    ) -> Result<(), RecipeError> {
        validate_resource_id(&id)?;
        validate_ingredient(&ingredient)?;
        if burn_ticks == 0 || burn_ticks > u32::from(u16::MAX) {
            return Err(RecipeError::InvalidParameter(format!(
                "burn_ticks must be in 1..={}, got {burn_ticks}",
                u16::MAX
            )));
        }
        self.0.add_plugin_fuel(
            ctx.name.map(str::to_owned),
            DynamicFuel {
                id,
                ingredient: OwnedRecipeIngredient::from(ingredient),
                burn_ticks,
            },
        );
        Ok(())
    }

    /// Removes a custom furnace fuel registered by this plugin.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn remove_fuel(&self, ctx: &HostContext<'_>, id: &str) -> bool {
        self.0.remove_plugin_fuel(ctx.name, id)
    }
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
    let mut parts = id.split(':');
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    if parts.next().is_some() {
        return Err(RecipeError::InvalidId(format!(
            "recipe identifier '{id}' contains multiple ':' separators"
        )));
    }
    let valid_ns = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    };
    let valid_path = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/'))
    };
    let ok = second.map_or_else(
        || valid_path(first),
        |path| valid_ns(first) && valid_path(path),
    );
    if !ok {
        return Err(RecipeError::InvalidId(format!(
            "recipe identifier '{id}' is not a valid resource key"
        )));
    }
    Ok(())
}

fn validate_item_key(key: &str) -> Result<(), RecipeError> {
    if key.is_empty() {
        return Err(RecipeError::InvalidIngredient(
            "item key cannot be empty".to_string(),
        ));
    }
    let stripped = key.strip_prefix("minecraft:").unwrap_or(key);
    if Item::from_registry_key(stripped).is_none() {
        return Err(RecipeError::InvalidIngredient(format!(
            "unknown item key '{key}'"
        )));
    }
    Ok(())
}

fn validate_ingredient(ing: &Ingredient) -> Result<(), RecipeError> {
    match ing {
        Ingredient::Item(id) => validate_item_key(id),
        Ingredient::Tag(tag) => {
            let trimmed = tag.strip_prefix('#').unwrap_or(tag);
            validate_resource_id(trimmed)
                .map_err(|_| RecipeError::InvalidIngredient(format!("invalid tag key '{tag}'")))
        }
        Ingredient::OneOf(items) => {
            if items.is_empty() {
                return Err(RecipeError::InvalidIngredient(
                    "one-of ingredient must contain at least one item".to_string(),
                ));
            }
            for id in items {
                validate_item_key(id)?;
            }
            Ok(())
        }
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
    recipe: ShapedRecipe,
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
    for (k, ing) in recipe.key {
        let mut chars = k.chars();
        let Some(ch) = chars.next() else {
            return Err(RecipeError::InvalidPattern(
                "shaped key symbol cannot be empty".to_string(),
            ));
        };
        if chars.next().is_some() || ch == ' ' {
            return Err(RecipeError::InvalidPattern(format!(
                "shaped key symbol '{k}' must be a single non-space character"
            )));
        }
        validate_ingredient(&ing)?;
        key_chars.insert(ch);
        owned_keys.push((ch, OwnedRecipeIngredient::from(ing)));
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

    let category = validate_crafting_category(recipe.category)?;
    let result = validated_recipe_output(&recipe.output).await?;

    Ok(DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped {
        recipe_id: Some(id),
        category,
        group: recipe.group,
        show_notification: recipe.show_notification.unwrap_or(true),
        key: owned_keys,
        pattern: recipe.pattern,
        result,
    }))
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
    for ing in &recipe.ingredients {
        validate_ingredient(ing)?;
    }
    let category = validate_crafting_category(recipe.category)?;
    let result = validated_recipe_output(&recipe.output).await?;

    Ok(DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
        recipe_id: Some(id),
        category,
        group: recipe.group,
        show_notification: recipe.show_notification.unwrap_or(true),
        ingredients: recipe
            .ingredients
            .into_iter()
            .map(OwnedRecipeIngredient::from)
            .collect(),
        result,
    }))
}

async fn build_validated_cooking(
    id: String,
    station: CookingType,
    recipe: CookingRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    validate_ingredient(&recipe.ingredient)?;
    if recipe.cooking_time == 0 || recipe.cooking_time > u32::from(u16::MAX) {
        return Err(RecipeError::InvalidParameter(format!(
            "cooking_time must be in 1..={}, got {}",
            u16::MAX,
            recipe.cooking_time
        )));
    }
    if !recipe.experience.is_finite() || recipe.experience < 0.0 {
        return Err(RecipeError::InvalidParameter(format!(
            "experience must be finite and non-negative, got {}",
            recipe.experience
        )));
    }
    let category = validate_cooking_category(recipe.category)?;
    let result = validated_recipe_output(&recipe.output).await?;

    let owned = OwnedCookingRecipe {
        recipe_id: id,
        category,
        group: recipe.group,
        ingredient: OwnedRecipeIngredient::from(recipe.ingredient),
        cooking_time: recipe.cooking_time as i32,
        experience: recipe.experience,
        result,
    };
    Ok(DynamicRecipe::Cooking(match station {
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
    validate_ingredient(&recipe.ingredient)?;
    let result = validated_recipe_output(&recipe.output).await?;
    Ok(DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
        recipe_id: id,
        group: recipe.group,
        ingredient: OwnedRecipeIngredient::from(recipe.ingredient),
        result,
    }))
}

async fn build_validated_smithing_transform(
    id: String,
    recipe: SmithingTransformRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    validate_ingredient(&recipe.template)?;
    validate_ingredient(&recipe.base)?;
    validate_ingredient(&recipe.addition)?;
    let result = validated_recipe_output(&recipe.output).await?;
    Ok(DynamicRecipe::SmithingTransform(
        OwnedSmithingTransformRecipe {
            recipe_id: id,
            template: OwnedRecipeIngredient::from(recipe.template),
            base: OwnedRecipeIngredient::from(recipe.base),
            addition: OwnedRecipeIngredient::from(recipe.addition),
            result,
        },
    ))
}

fn build_validated_smithing_trim(
    id: String,
    recipe: SmithingTrimRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    validate_ingredient(&recipe.template)?;
    validate_ingredient(&recipe.base)?;
    validate_ingredient(&recipe.addition)?;
    validate_resource_id(&recipe.pattern).map_err(|_| {
        RecipeError::InvalidParameter(format!("invalid trim pattern '{}'", recipe.pattern))
    })?;
    Ok(DynamicRecipe::SmithingTrim(OwnedSmithingTrimRecipe {
        recipe_id: id,
        template: OwnedRecipeIngredient::from(recipe.template),
        base: OwnedRecipeIngredient::from(recipe.base),
        addition: OwnedRecipeIngredient::from(recipe.addition),
        pattern: recipe.pattern,
    }))
}

fn build_validated_brewing(
    id: String,
    recipe: BrewingRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    validate_item_key(&recipe.input_item)?;
    validate_item_key(&recipe.reagent)?;
    validate_item_key(&recipe.output_item).map_err(|_| {
        RecipeError::InvalidOutput(format!("unknown output item '{}'", recipe.output_item))
    })?;
    if let Some(potion) = &recipe.input_potion {
        validate_resource_id(potion).map_err(|_| {
            RecipeError::InvalidIngredient(format!("invalid input potion '{potion}'"))
        })?;
    }
    if let Some(potion) = &recipe.output_potion {
        validate_resource_id(potion)
            .map_err(|_| RecipeError::InvalidOutput(format!("invalid output potion '{potion}'")))?;
    }
    Ok(DynamicRecipe::Brewing(OwnedBrewingRecipe {
        recipe_id: id,
        input_item: recipe.input_item,
        input_potion: recipe.input_potion,
        reagent: recipe.reagent,
        output_item: recipe.output_item,
        output_potion: recipe.output_potion,
    }))
}

async fn build_validated_transmute(
    id: String,
    recipe: TransmuteRecipe,
) -> Result<DynamicRecipe, RecipeError> {
    validate_ingredient(&recipe.input)?;
    validate_ingredient(&recipe.material)?;
    let category = validate_crafting_category(recipe.category)?;
    let result = validated_recipe_output(&recipe.output).await?;
    Ok(DynamicRecipe::Crafting(OwnedCraftingRecipe::Transmute {
        recipe_id: Some(id),
        category,
        group: recipe.group,
        input: OwnedRecipeIngredient::from(recipe.input),
        material: OwnedRecipeIngredient::from(recipe.material),
        result,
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

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item_stack::ItemStack as CoreItemStack;

    fn shared_stack(stack: CoreItemStack) -> ItemStack {
        Arc::new(tokio::sync::Mutex::new(stack))
    }

    #[tokio::test]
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
                        ingredient: Ingredient::Item("minecraft:stone".to_string()),
                        output: shared_stack(CoreItemStack::new(1, &Item::DIAMOND)),
                        group: None,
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
                        ingredient: Ingredient::Item("minecraft:stone".to_string()),
                        output: shared_stack(CoreItemStack::EMPTY.clone()),
                        group: None,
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
                    Recipe::Shaped(ShapedRecipe {
                        pattern: vec!["XY".to_string()],
                        key: vec![(
                            "X".to_string(),
                            Ingredient::Item("minecraft:stick".to_string()),
                        )],
                        output: shared_stack(CoreItemStack::new(1, &Item::DIAMOND)),
                        group: None,
                        category: None,
                        show_notification: None,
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
                        ingredients: vec![Ingredient::Item("minecraft:stick".to_string())],
                        output: shared_stack(CoreItemStack::new(1, &Item::DIAMOND)),
                        group: None,
                        category: Some(RecipeCategory::Food),
                        show_notification: Some(false),
                    }),
                )
                .await,
            Err(RecipeError::InvalidCategory(_))
        ));

        // Invalid fuel burn ticks (0)
        assert!(matches!(
            manager.register_fuel(
                &ctx,
                "test:zero_fuel".to_string(),
                Ingredient::Item("minecraft:emerald".to_string()),
                0,
            ),
            Err(RecipeError::InvalidParameter(_))
        ));

        // Valid fuel succeeds and can be removed
        assert!(
            manager
                .register_fuel(
                    &ctx,
                    "test:emerald_fuel".to_string(),
                    Ingredient::Item("minecraft:emerald".to_string()),
                    1600,
                )
                .is_ok()
        );
        assert_eq!(manager.0.get_fuel_burn_ticks(&Item::EMERALD), Some(1600));
        assert!(manager.remove_fuel(&ctx, "test:emerald_fuel"));
        assert_eq!(manager.0.get_fuel_burn_ticks(&Item::EMERALD), None);
    }
}
