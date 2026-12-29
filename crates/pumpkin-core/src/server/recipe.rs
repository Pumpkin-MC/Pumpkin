use std::sync::{Arc, RwLock};

use pumpkin_data::{
    item::Item,
    recipes::{CookingRecipeKind, get_cooking_recipe_with_ingredient, get_recipe_experience},
};
use pumpkin_inventory::crafting::recipe_provider::{GenericCookingRecipe, RecipeProvider};
pub use pumpkin_protocol::codec::recipe::DynamicRecipe;
use pumpkin_protocol::codec::recipe::{OwnedCookingRecipe, OwnedCookingRecipeType};

pub(crate) fn built_in_cooking_recipe(
    item: &Item,
    kind: CookingRecipeKind,
) -> Option<GenericCookingRecipe> {
    get_cooking_recipe_with_ingredient(item, kind).map(GenericCookingRecipe::Vanilla)
}

struct DynamicRecipes {
    all: Vec<DynamicRecipe>,
    /// The cooking recipes in `all`, indexed by [`CookingRecipeKind`]. Furnaces look them up
    /// every tick.
    cooking: [Vec<Arc<OwnedCookingRecipe>>; 4],
}

impl DynamicRecipes {
    const fn new() -> Self {
        Self {
            all: Vec::new(),
            cooking: [const { Vec::new() }; 4],
        }
    }

    fn push(&mut self, recipe: DynamicRecipe) {
        if let DynamicRecipe::Cooking(cooking) = &recipe {
            let (kind, cooking) = match cooking {
                OwnedCookingRecipeType::Blasting(r) => (CookingRecipeKind::Blasting, r),
                OwnedCookingRecipeType::Smelting(r) => (CookingRecipeKind::Smelting, r),
                OwnedCookingRecipeType::Smoking(r) => (CookingRecipeKind::Smoking, r),
                OwnedCookingRecipeType::CampfireCooking(r) => {
                    (CookingRecipeKind::CampfireCooking, r)
                }
            };
            self.cooking[kind as usize].push(cooking.clone());
        }
        self.all.push(recipe);
    }
}

pub struct RecipeManager {
    dynamic_recipes: RwLock<DynamicRecipes>,
}

impl Default for RecipeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RecipeManager {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            dynamic_recipes: RwLock::new(DynamicRecipes::new()),
        }
    }

    pub fn add_recipe(&self, recipe: DynamicRecipe) {
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recipes.push(recipe);
    }

    pub fn add_recipes(&self, new_recipes: impl IntoIterator<Item = DynamicRecipe>) {
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for recipe in new_recipes {
            recipes.push(recipe);
        }
    }

    pub fn set_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        let mut recipes = DynamicRecipes::new();
        for recipe in new_recipes {
            recipes.push(recipe);
        }
        *self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = recipes;
    }

    pub fn clear(&self) {
        self.set_recipes(Vec::new());
    }

    pub fn get_dynamic_recipes_internal(&self) -> Vec<DynamicRecipe> {
        self.dynamic_recipes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .all
            .clone()
    }
}

impl RecipeProvider for RecipeManager {
    fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe> {
        self.dynamic_recipes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .all
            .clone()
    }

    fn get_cooking_recipe(
        &self,
        item: &Item,
        kind: CookingRecipeKind,
    ) -> Option<GenericCookingRecipe> {
        built_in_cooking_recipe(item, kind.clone()).or_else(|| {
            self.dynamic_recipes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cooking[kind as usize]
                .iter()
                .find(|recipe| recipe.ingredient.match_item(item))
                .cloned()
                .map(GenericCookingRecipe::Dynamic)
        })
    }

    // TODO: key recipes by id like vanilla `RecipeMap`, so a data pack replaces a built-in recipe.
    // Until then one that reuses a built-in id for another ingredient gives the built-in experience.
    fn get_cooking_experience(&self, recipe_id: &str) -> Option<f32> {
        get_recipe_experience(recipe_id).or_else(|| {
            self.dynamic_recipes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cooking
                .iter()
                .flatten()
                .find(|recipe| recipe.recipe_id == recipe_id)
                .map(|recipe| recipe.experience)
        })
    }
}
