use pumpkin_data::recipes::RecipeCategoryTypes;
use pumpkin_macros::api;
use pumpkin_protocol::codec::recipe::{
    DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe,
    OwnedRecipeIngredient, OwnedRecipeResult,
};
use std::sync::Arc;

pub const API_SINCE: &str = "0.1.0";

#[api(resource = "item-stack")]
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

#[api(resource = "recipe-manager", mapped)]
impl RecipeManager {
    /// Registers a shaped crafting recipe.
    pub async fn register_shaped(&self, id: String, recipe: ShapedRecipe) {
        let result = recipe_output(&recipe.output).await;

        let category = recipe
            .category
            .map_or(RecipeCategoryTypes::Misc, to_data_category);

        let owned_recipe = OwnedCraftingRecipe::Shaped {
            recipe_id: Some(id),
            category,
            group: recipe.group,
            show_notification: recipe.show_notification.unwrap_or(true),
            key: recipe
                .key
                .into_iter()
                .map(|(k, ing)| (k.chars().next().unwrap_or(' '), to_owned_ingredient(ing)))
                .collect(),
            pattern: recipe.pattern,
            result,
        };

        self.0.add_recipe(DynamicRecipe::Crafting(owned_recipe));
    }

    /// Registers a shapeless crafting recipe.
    pub async fn register_shapeless(&self, id: String, recipe: ShapelessRecipe) {
        let result = recipe_output(&recipe.output).await;

        let category = recipe
            .category
            .map_or(RecipeCategoryTypes::Misc, to_data_category);

        let owned_recipe = OwnedCraftingRecipe::Shapeless {
            recipe_id: Some(id),
            category,
            group: recipe.group,
            ingredients: recipe
                .ingredients
                .into_iter()
                .map(to_owned_ingredient)
                .collect(),
            result,
        };

        self.0.add_recipe(DynamicRecipe::Crafting(owned_recipe));
    }

    /// Registers a cooking recipe.
    pub async fn register_cooking(
        &self,
        id: String,
        station_type: CookingType,
        recipe: CookingRecipe,
    ) {
        let result = recipe_output(&recipe.output).await;

        let category = recipe
            .category
            .map_or(RecipeCategoryTypes::Misc, to_data_category);

        let owned_cooking = OwnedCookingRecipe {
            recipe_id: id,
            category,
            group: recipe.group,
            ingredient: to_owned_ingredient(recipe.ingredient),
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

        self.0.add_recipe(dynamic_recipe);
    }
}

async fn recipe_output(stack: &ItemStack) -> OwnedRecipeResult {
    let stack = stack.lock().await;
    OwnedRecipeResult {
        item_id: stack.item.registry_key.to_string(),
        count: stack.item_count,
    }
}

const fn to_data_category(cat: RecipeCategory) -> RecipeCategoryTypes {
    match cat {
        RecipeCategory::Building => RecipeCategoryTypes::Building,
        RecipeCategory::Redstone => RecipeCategoryTypes::Restone,
        RecipeCategory::Equipment => RecipeCategoryTypes::Equipment,
        RecipeCategory::Misc => RecipeCategoryTypes::Misc,
        RecipeCategory::Food => RecipeCategoryTypes::Food,
        RecipeCategory::Blocks => RecipeCategoryTypes::Blocks,
    }
}

fn to_owned_ingredient(ing: Ingredient) -> OwnedRecipeIngredient {
    match ing {
        Ingredient::Item(id) => OwnedRecipeIngredient::Simple(id),
        Ingredient::Tag(tag) => OwnedRecipeIngredient::Tagged(tag),
        Ingredient::OneOf(items) => OwnedRecipeIngredient::OneOf(items),
    }
}
