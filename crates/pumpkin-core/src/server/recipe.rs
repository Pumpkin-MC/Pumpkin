use std::sync::RwLock;

use crate::net::java::JavaClient;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
use pumpkin_inventory::smithing_table_screen_handler::smithing_property_sets;
use pumpkin_protocol::java::client::play::CUpdateRecipes;
use pumpkin_protocol::ser::WritingError;

pub use pumpkin_protocol::codec::recipe::DynamicRecipe;

pub struct RecipeManager {
    dynamic_recipes: RwLock<Vec<DynamicRecipe>>,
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
            dynamic_recipes: RwLock::new(Vec::new()),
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
        recipes.extend(new_recipes);
    }

    pub fn set_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *recipes = new_recipes;
    }

    pub fn clear(&self) {
        let mut recipes = self
            .dynamic_recipes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        recipes.clear();
    }

    pub fn get_dynamic_recipes_internal(&self) -> Vec<DynamicRecipe> {
        self.dynamic_recipes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Queued under the recipe lock, so a newer reload cannot send its sets first.
    pub(crate) fn send_smithing_property_sets<'a>(
        &self,
        clients: impl IntoIterator<Item = &'a JavaClient>,
    ) {
        let recipes = self
            .dynamic_recipes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(sets) = encode_smithing_property_sets(&recipes) else {
            return;
        };
        for client in clients {
            if client.version.load() == CURRENT_MC_VERSION {
                client.try_send_packet(&CUpdateRecipes::new(&sets));
            }
        }
    }
}

impl RecipeProvider for RecipeManager {
    fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe> {
        self.dynamic_recipes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

pub(crate) fn encode_smithing_property_sets(
    recipes: &[DynamicRecipe],
) -> Result<Vec<u8>, WritingError> {
    let [template, base, addition] = smithing_property_sets(recipes);
    CUpdateRecipes::encode_item_property_sets(&[
        ("minecraft:smithing_template", &template),
        ("minecraft:smithing_base", &base),
        ("minecraft:smithing_addition", &addition),
    ])
}
