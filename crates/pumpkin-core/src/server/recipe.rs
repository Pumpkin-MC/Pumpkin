use std::sync::RwLock;

use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
pub use pumpkin_protocol::codec::recipe::DynamicRecipe;

struct PluginRecipeEntry {
    owner: Option<String>,
    recipe: DynamicRecipe,
}

#[derive(Default)]
struct RecipeStore {
    datapack_recipes: Vec<DynamicRecipe>,
    plugin_recipes: Vec<PluginRecipeEntry>,
    combined: Vec<DynamicRecipe>,
}

impl RecipeStore {
    fn rebuild(&mut self) {
        self.combined.clear();
        self.combined
            .reserve(self.datapack_recipes.len() + self.plugin_recipes.len());
        self.combined.extend(self.datapack_recipes.iter().cloned());
        self.combined
            .extend(self.plugin_recipes.iter().map(|entry| entry.recipe.clone()));
    }
}

pub struct RecipeManager {
    store: RwLock<RecipeStore>,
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
            store: RwLock::new(RecipeStore {
                datapack_recipes: Vec::new(),
                plugin_recipes: Vec::new(),
                combined: Vec::new(),
            }),
        }
    }

    pub fn add_recipe(&self, recipe: DynamicRecipe) {
        self.add_plugin_recipe(None, recipe);
    }

    /// Registers a plugin-owned dynamic recipe, replacing any existing recipe with the same owner and ID.
    pub fn add_plugin_recipe(&self, owner: Option<String>, recipe: DynamicRecipe) {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(new_id) = recipe.recipe_id()
            && let Some(existing) = store
                .plugin_recipes
                .iter_mut()
                .find(|entry| entry.owner == owner && entry.recipe.recipe_id() == Some(new_id))
        {
            existing.recipe = recipe;
            store.rebuild();
            return;
        }
        store
            .plugin_recipes
            .push(PluginRecipeEntry { owner, recipe });
        store.rebuild();
    }

    pub fn add_recipes(&self, new_recipes: impl IntoIterator<Item = DynamicRecipe>) {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store
            .plugin_recipes
            .extend(new_recipes.into_iter().map(|recipe| PluginRecipeEntry {
                owner: None,
                recipe,
            }));
        store.rebuild();
    }

    /// Replaces datapack recipes while preserving plugin-registered recipes.
    pub fn set_datapack_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.datapack_recipes = new_recipes;
        store.rebuild();
    }

    /// Replaces datapack recipes while preserving plugin-registered recipes.
    pub fn set_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        self.set_datapack_recipes(new_recipes);
    }

    /// Removes a single plugin recipe matching `recipe_id` and `owner`.
    #[must_use]
    pub fn remove_plugin_recipe(&self, owner: Option<&str>, recipe_id: &str) -> bool {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = store.plugin_recipes.len();
        store.plugin_recipes.retain(|entry| {
            let id_matches = entry.recipe.recipe_id() == Some(recipe_id);
            let owner_matches = owner.is_none_or(|o| entry.owner.as_deref() == Some(o));
            !(id_matches && owner_matches)
        });
        let removed = store.plugin_recipes.len() != before;
        if removed {
            store.rebuild();
        }
        removed
    }

    /// Removes all dynamic recipes registered by `owner`, leaving datapack and other plugins' recipes intact.
    pub fn remove_plugin_recipes(&self, owner: &str) -> usize {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = store.plugin_recipes.len();
        store
            .plugin_recipes
            .retain(|entry| entry.owner.as_deref() != Some(owner));
        let removed = before - store.plugin_recipes.len();
        if removed > 0 {
            store.rebuild();
        }
        removed
    }

    pub fn clear(&self) {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.datapack_recipes.clear();
        store.plugin_recipes.clear();
        store.combined.clear();
    }

    pub fn get_dynamic_recipes_internal(&self) -> Vec<DynamicRecipe> {
        self.store
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .combined
            .clone()
    }
}

impl RecipeProvider for RecipeManager {
    fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe> {
        self.get_dynamic_recipes_internal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::recipes::RecipeCategoryTypes;
    use pumpkin_protocol::codec::recipe::{
        OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult,
    };

    fn shapeless(id: &str) -> DynamicRecipe {
        DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
            recipe_id: Some(id.to_string()),
            category: RecipeCategoryTypes::Misc,
            group: None,
            ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:stick".to_string())],
            result: OwnedRecipeResult::from_id_count("minecraft:diamond".to_string(), 1),
        })
    }

    #[test]
    fn plugin_recipe_ownership_and_datapack_reload_preservation() {
        let manager = RecipeManager::new();
        manager.set_datapack_recipes(vec![shapeless("dp:one")]);
        manager.add_plugin_recipe(Some("plugin_a".to_string()), shapeless("a:first"));
        manager.add_plugin_recipe(Some("plugin_a".to_string()), shapeless("a:second"));
        manager.add_plugin_recipe(Some("plugin_b".to_string()), shapeless("b:first"));

        // Re-registering the same ID from the same plugin replaces in place without duplicating.
        manager.add_plugin_recipe(Some("plugin_a".to_string()), shapeless("a:first"));

        // Datapack reload replaces datapack recipes without dropping plugin recipes.
        manager.set_datapack_recipes(vec![shapeless("dp:two")]);
        let ids: Vec<_> = manager
            .get_dynamic_recipes()
            .into_iter()
            .filter_map(|r| r.recipe_id().map(str::to_owned))
            .collect();
        assert_eq!(ids, vec!["dp:two", "a:first", "a:second", "b:first"]);

        // Unloading plugin_a removes only plugin_a's recipes.
        assert_eq!(manager.remove_plugin_recipes("plugin_a"), 2);
        let ids_after_unload: Vec<_> = manager
            .get_dynamic_recipes()
            .into_iter()
            .filter_map(|r| r.recipe_id().map(str::to_owned))
            .collect();
        assert_eq!(ids_after_unload, vec!["dp:two", "b:first"]);
    }
}
