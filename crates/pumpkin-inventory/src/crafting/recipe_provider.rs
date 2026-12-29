use std::sync::Arc;

use pumpkin_data::{
    data_component_impl::{DataComponentImpl, MaxStackSizeImpl, get},
    item::Item,
    recipes::{CookingRecipe, CookingRecipeKind},
};
use pumpkin_protocol::codec::recipe::{DynamicRecipe, OwnedCookingRecipe};

pub trait RecipeProvider: Send + Sync {
    fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe>;

    /// The recipe that cooks `item`. Built-in recipes come first, as in crafting.
    fn get_cooking_recipe(
        &self,
        item: &Item,
        kind: CookingRecipeKind,
    ) -> Option<GenericCookingRecipe>;

    /// The experience for one use of the cooking recipe `recipe_id`.
    fn get_cooking_experience(&self, recipe_id: &str) -> Option<f32>;
}

#[derive(Clone)]
pub enum GenericCookingRecipe {
    Vanilla(&'static CookingRecipe),
    Dynamic(Arc<OwnedCookingRecipe>),
}

impl GenericCookingRecipe {
    #[must_use]
    pub fn recipe_id(&self) -> &str {
        match self {
            Self::Vanilla(recipe) => recipe.recipe_id,
            Self::Dynamic(recipe) => &recipe.recipe_id,
        }
    }

    #[must_use]
    pub fn cooking_time(&self) -> i32 {
        match self {
            Self::Vanilla(recipe) => recipe.cookingtime,
            Self::Dynamic(recipe) => recipe.cooking_time,
        }
    }

    #[must_use]
    pub fn result_id(&self) -> &str {
        match self {
            Self::Vanilla(recipe) => recipe.result.id,
            Self::Dynamic(recipe) => &recipe.result.item_id,
        }
    }

    /// The cooked item and its count, or none when the item is unknown or the count does not fit
    /// in one stack, as in vanilla `ItemStackTemplate#create`.
    #[must_use]
    pub fn result(&self) -> Option<(&'static Item, u8)> {
        let count = match self {
            Self::Vanilla(recipe) => recipe.result.count,
            Self::Dynamic(recipe) => recipe.result.count,
        };
        let item = Item::from_registry_key(self.result_id())?;
        let max_count = item
            .components
            .iter()
            .find(|(id, _)| *id == MaxStackSizeImpl::get_enum())
            .map_or(1, |(_, component)| get::<MaxStackSizeImpl>(*component).size);
        (1..=max_count).contains(&count).then_some((item, count))
    }
}

#[derive(Clone, Copy)]
pub enum GenericRecipe<'a> {
    Vanilla(&'a pumpkin_data::recipes::CraftingRecipeTypes),
    Dynamic(&'a pumpkin_protocol::codec::recipe::OwnedCraftingRecipe),
}

#[derive(Clone, Copy)]
pub enum IngredientRef<'a> {
    Vanilla(&'a pumpkin_data::recipes::RecipeIngredientTypes),
    Dynamic(&'a pumpkin_protocol::codec::recipe::OwnedRecipeIngredient),
}

impl IngredientRef<'_> {
    #[must_use]
    pub fn match_item(&self, item: &pumpkin_data::item::Item) -> bool {
        match self {
            Self::Vanilla(v) => v.match_item(item),
            Self::Dynamic(d) => d.match_item(item),
        }
    }
}
