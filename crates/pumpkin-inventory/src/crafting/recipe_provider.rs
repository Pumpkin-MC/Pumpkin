use std::sync::Arc;

use pumpkin_protocol::codec::recipe::{DynamicFuel, DynamicRecipe};

pub trait RecipeProvider: Send + Sync {
    fn get_dynamic_recipes(&self) -> Arc<[DynamicRecipe]>;

    fn get_dynamic_fuels(&self) -> Arc<[DynamicFuel]> {
        Arc::from([])
    }

    fn get_fuel_burn_ticks(&self, item: &pumpkin_data::item::Item) -> Option<u32> {
        self.get_dynamic_fuels()
            .iter()
            .find(|fuel| fuel.ingredient.match_item(item))
            .map(|fuel| fuel.burn_ticks)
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
