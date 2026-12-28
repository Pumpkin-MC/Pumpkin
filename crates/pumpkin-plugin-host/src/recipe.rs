use crate::HostContext;
use pumpkin_data::recipes::RecipeCategoryTypes;
use pumpkin_macros::api;
use pumpkin_protocol::codec::recipe::{
    DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe,
    OwnedRecipeIngredient, OwnedRecipeResult, OwnedStonecutterRecipe,
};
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
}

async fn recipe_output(stack: &ItemStack) -> OwnedRecipeResult {
    let stack = stack.lock().await;
    OwnedRecipeResult::from_stack(stack.clone())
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
