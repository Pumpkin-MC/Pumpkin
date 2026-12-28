use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use pumpkin_data::{
    item::Item,
    item_stack::ItemStack,
    recipes::{CookingRecipe, CookingRecipeKind, get_cooking_recipe_with_ingredient},
};
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
pub use pumpkin_protocol::codec::recipe::{
    DynamicFuel, DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType,
};

/// Unified resolved cooking recipe from either static vanilla data or a dynamic recipe.
#[derive(Clone)]
pub struct ResolvedCookingRecipe {
    pub recipe_id: String,
    pub cooking_time: i32,
    pub experience: f32,
    pub result_id: String,
    pub result: ItemStack,
    pub is_dynamic: bool,
}

impl ResolvedCookingRecipe {
    #[must_use]
    pub fn from_vanilla(recipe: &CookingRecipe) -> Option<Self> {
        let key = recipe
            .result
            .id
            .strip_prefix("minecraft:")
            .unwrap_or(recipe.result.id);
        let item = Item::from_registry_key(key)?;
        Some(Self {
            recipe_id: recipe.recipe_id.to_string(),
            cooking_time: recipe.cookingtime,
            experience: recipe.experience,
            result_id: recipe.result.id.to_string(),
            result: ItemStack::new(recipe.result.count, item),
            is_dynamic: false,
        })
    }

    #[must_use]
    pub fn from_dynamic(recipe: &OwnedCookingRecipe) -> Option<Self> {
        let stack = recipe.result.to_item_stack();
        if stack.is_empty() {
            return None;
        }
        Some(Self {
            recipe_id: recipe.recipe_id.clone(),
            cooking_time: recipe.cooking_time,
            experience: recipe.experience,
            result_id: recipe.result.item_id.clone(),
            result: stack,
            is_dynamic: true,
        })
    }
}

struct PluginRecipeEntry {
    owner: Option<String>,
    recipe: DynamicRecipe,
}

struct PluginFuelEntry {
    owner: Option<String>,
    fuel: DynamicFuel,
}

struct RecipeStore {
    datapack_recipes: Vec<DynamicRecipe>,
    plugin_recipes: Vec<PluginRecipeEntry>,
    combined: Arc<[DynamicRecipe]>,
    plugin_fuels: Vec<PluginFuelEntry>,
    combined_fuels: Arc<[DynamicFuel]>,
}

impl Default for RecipeStore {
    fn default() -> Self {
        Self {
            datapack_recipes: Vec::new(),
            plugin_recipes: Vec::new(),
            combined: Arc::from([]),
            plugin_fuels: Vec::new(),
            combined_fuels: Arc::from([]),
        }
    }
}

impl RecipeStore {
    fn rebuild(&mut self) {
        let mut combined =
            Vec::with_capacity(self.datapack_recipes.len() + self.plugin_recipes.len());
        combined.extend(self.datapack_recipes.iter().cloned());
        combined.extend(self.plugin_recipes.iter().map(|entry| entry.recipe.clone()));
        self.combined = Arc::from(combined);
    }

    fn rebuild_fuels(&mut self) {
        let fuels: Vec<DynamicFuel> = self
            .plugin_fuels
            .iter()
            .map(|entry| entry.fuel.clone())
            .collect();
        self.combined_fuels = Arc::from(fuels);
    }
}

pub struct RecipeManager {
    store: RwLock<RecipeStore>,
    sync_batch_depth: AtomicUsize,
    sync_pending: AtomicBool,
}

impl Default for RecipeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RecipeManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            store: RwLock::new(RecipeStore::default()),
            sync_batch_depth: AtomicUsize::new(0),
            sync_pending: AtomicBool::new(false),
        }
    }

    pub(crate) fn enter_sync_batch(&self) {
        self.sync_batch_depth.fetch_add(1, Ordering::AcqRel);
    }

    /// Leaves a sync batch scope and returns `true` if a deferred sync should now be flushed.
    pub(crate) fn leave_sync_batch(&self) -> bool {
        let prev = self.sync_batch_depth.fetch_sub(1, Ordering::AcqRel);
        prev == 1 && self.sync_pending.swap(false, Ordering::AcqRel)
    }

    /// Marks a sync as pending and returns `true` if currently inside a sync batch.
    pub(crate) fn defer_sync_if_batched(&self) -> bool {
        if self.sync_batch_depth.load(Ordering::Acquire) > 0 {
            self.sync_pending.store(true, Ordering::Release);
            true
        } else {
            false
        }
    }

    pub(crate) fn clear_pending_sync(&self) {
        self.sync_pending.store(false, Ordering::Release);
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

    /// Registers a plugin-owned custom furnace fuel, replacing any existing fuel with the same owner and ID.
    pub fn add_plugin_fuel(&self, owner: Option<String>, fuel: DynamicFuel) {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = store
            .plugin_fuels
            .iter_mut()
            .find(|entry| entry.owner == owner && entry.fuel.id == fuel.id)
        {
            existing.fuel = fuel;
            store.rebuild_fuels();
            return;
        }
        store.plugin_fuels.push(PluginFuelEntry { owner, fuel });
        store.rebuild_fuels();
    }

    /// Removes a single custom furnace fuel matching `fuel_id` and `owner`.
    #[must_use]
    pub fn remove_plugin_fuel(&self, owner: Option<&str>, fuel_id: &str) -> bool {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = store.plugin_fuels.len();
        store.plugin_fuels.retain(|entry| {
            let id_matches = entry.fuel.id == fuel_id;
            let owner_matches = owner.is_none_or(|o| entry.owner.as_deref() == Some(o));
            !(id_matches && owner_matches)
        });
        let removed = store.plugin_fuels.len() != before;
        if removed {
            store.rebuild_fuels();
        }
        removed
    }

    /// Removes all dynamic recipes and custom fuels registered by `owner`, leaving datapack and
    /// other plugins' registrations intact.
    pub fn remove_plugin_recipes(&self, owner: &str) -> usize {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before_recipes = store.plugin_recipes.len();
        store
            .plugin_recipes
            .retain(|entry| entry.owner.as_deref() != Some(owner));
        let removed_recipes = before_recipes - store.plugin_recipes.len();
        if removed_recipes > 0 {
            store.rebuild();
        }

        let before_fuels = store.plugin_fuels.len();
        store
            .plugin_fuels
            .retain(|entry| entry.owner.as_deref() != Some(owner));
        let removed_fuels = before_fuels - store.plugin_fuels.len();
        if removed_fuels > 0 {
            store.rebuild_fuels();
        }

        removed_recipes + removed_fuels
    }

    pub fn clear(&self) {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.datapack_recipes.clear();
        store.plugin_recipes.clear();
        store.combined = Arc::from([]);
        store.plugin_fuels.clear();
        store.combined_fuels = Arc::from([]);
    }

    #[must_use]
    pub fn get_dynamic_recipes_internal(&self) -> Arc<[DynamicRecipe]> {
        Arc::clone(
            &self
                .store
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .combined,
        )
    }

    #[must_use]
    pub fn get_dynamic_fuels_internal(&self) -> Arc<[DynamicFuel]> {
        Arc::clone(
            &self
                .store
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .combined_fuels,
        )
    }

    /// Looks up a cooking recipe for `item` and `kind` across static vanilla data and dynamic recipes.
    #[must_use]
    pub fn find_cooking_recipe(
        &self,
        item: &Item,
        kind: &CookingRecipeKind,
    ) -> Option<ResolvedCookingRecipe> {
        if let Some(vanilla) = get_cooking_recipe_with_ingredient(item, kind.clone())
            && let Some(resolved) = ResolvedCookingRecipe::from_vanilla(vanilla)
        {
            return Some(resolved);
        }

        let dynamic = self.get_dynamic_recipes_internal();
        for recipe in dynamic.iter() {
            let ((
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(cooking)),
                CookingRecipeKind::Smelting,
            )
            | (
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Blasting(cooking)),
                CookingRecipeKind::Blasting,
            )
            | (
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Smoking(cooking)),
                CookingRecipeKind::Smoking,
            )
            | (
                DynamicRecipe::Cooking(OwnedCookingRecipeType::CampfireCooking(cooking)),
                CookingRecipeKind::CampfireCooking,
            )) = (recipe, kind)
            else {
                continue;
            };
            if cooking.ingredient.match_item(item)
                && let Some(resolved) = ResolvedCookingRecipe::from_dynamic(cooking)
            {
                return Some(resolved);
            }
        }
        None
    }

    /// Looks up the burn ticks of a custom registered fuel for `item`.
    #[must_use]
    pub fn get_fuel_burn_ticks(&self, item: &Item) -> Option<u32> {
        self.get_dynamic_fuels_internal()
            .iter()
            .find(|fuel| fuel.ingredient.match_item(item))
            .map(|fuel| fuel.burn_ticks)
    }
}

impl RecipeProvider for RecipeManager {
    fn get_dynamic_recipes(&self) -> Arc<[DynamicRecipe]> {
        self.get_dynamic_recipes_internal()
    }

    fn get_dynamic_fuels(&self) -> Arc<[DynamicFuel]> {
        self.get_dynamic_fuels_internal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::data_component_impl::CustomNameImpl;
    use pumpkin_data::recipes::RecipeCategoryTypes;
    use pumpkin_protocol::codec::recipe::{
        OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult,
    };

    fn shapeless(id: &str) -> DynamicRecipe {
        DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
            recipe_id: Some(id.to_string()),
            category: RecipeCategoryTypes::Misc,
            group: None,
            show_notification: true,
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

        // Snapshot reads share the same Arc allocation without cloning.
        let snap1 = manager.get_dynamic_recipes();
        let snap2 = manager.get_dynamic_recipes();
        assert!(Arc::ptr_eq(&snap1, &snap2));

        // Datapack reload replaces datapack recipes without dropping plugin recipes.
        manager.set_datapack_recipes(vec![shapeless("dp:two")]);
        let ids: Vec<_> = manager
            .get_dynamic_recipes()
            .iter()
            .filter_map(|r| r.recipe_id().map(str::to_owned))
            .collect();
        assert_eq!(ids, vec!["dp:two", "a:first", "a:second", "b:first"]);

        // Unloading plugin_a removes only plugin_a's recipes.
        assert_eq!(manager.remove_plugin_recipes("plugin_a"), 2);
        let ids_after_unload: Vec<_> = manager
            .get_dynamic_recipes()
            .iter()
            .filter_map(|r| r.recipe_id().map(str::to_owned))
            .collect();
        assert_eq!(ids_after_unload, vec!["dp:two", "b:first"]);
    }

    #[test]
    fn custom_fuels_lookup_and_cleanup_on_plugin_unload() {
        let manager = RecipeManager::new();
        manager.add_plugin_fuel(
            Some("plugin_a".to_string()),
            DynamicFuel {
                id: "plugin_a:emerald_fuel".to_string(),
                ingredient: OwnedRecipeIngredient::Simple("minecraft:emerald".to_string()),
                burn_ticks: 3200,
            },
        );
        manager.add_plugin_fuel(
            Some("plugin_b".to_string()),
            DynamicFuel {
                id: "plugin_b:diamond_fuel".to_string(),
                ingredient: OwnedRecipeIngredient::Simple("minecraft:diamond".to_string()),
                burn_ticks: 6400,
            },
        );

        assert_eq!(manager.get_fuel_burn_ticks(&Item::EMERALD), Some(3200));
        assert_eq!(manager.get_fuel_burn_ticks(&Item::DIAMOND), Some(6400));
        assert_eq!(manager.get_fuel_burn_ticks(&Item::DIRT), None);

        // Unloading plugin_a removes its custom fuels but preserves plugin_b's fuels.
        assert_eq!(manager.remove_plugin_recipes("plugin_a"), 1);
        assert_eq!(manager.get_fuel_burn_ticks(&Item::EMERALD), None);
        assert_eq!(manager.get_fuel_burn_ticks(&Item::DIAMOND), Some(6400));

        // Explicit remove_plugin_fuel removes plugin_b's fuel.
        assert!(manager.remove_plugin_fuel(Some("plugin_b"), "plugin_b:diamond_fuel"));
        assert_eq!(manager.get_fuel_burn_ticks(&Item::DIAMOND), None);
    }

    #[test]
    fn dynamic_cooking_lookup_preserves_components_time_and_xp() {
        let manager = RecipeManager::new();
        let mut output = ItemStack::new(2, &Item::GOLD_INGOT);
        let custom_name = CustomNameImpl {
            name: pumpkin_util::text::TextComponent::text("Refined Gold"),
        };
        output.set_data_component(custom_name.clone());

        manager.add_plugin_recipe(
            Some("test".to_string()),
            DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(OwnedCookingRecipe {
                recipe_id: "test:smelt_dirt".to_string(),
                category: RecipeCategoryTypes::Misc,
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".to_string()),
                cooking_time: 80,
                experience: 1.5,
                result: OwnedRecipeResult::from_stack(output),
            })),
        );

        let resolved = manager
            .find_cooking_recipe(&Item::DIRT, &CookingRecipeKind::Smelting)
            .expect("dynamic smelting recipe should match");
        assert_eq!(resolved.recipe_id, "test:smelt_dirt");
        assert_eq!(resolved.cooking_time, 80);
        assert!((resolved.experience - 1.5).abs() < f32::EPSILON);
        assert_eq!(resolved.result.item.id, Item::GOLD_INGOT.id);
        assert_eq!(resolved.result.item_count, 2);
        assert_eq!(
            resolved
                .result
                .get_data_component::<CustomNameImpl>()
                .map(|c| c.name.clone()),
            Some(custom_name.name)
        );
        assert!(
            manager
                .find_cooking_recipe(&Item::DIRT, &CookingRecipeKind::Blasting)
                .is_none()
        );
    }
}
