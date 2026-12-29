use std::borrow::Cow;
use std::sync::{Arc, Mutex, RwLock, Weak};

use pumpkin_data::{
    item::Item,
    item_stack::ItemStack,
    recipes::{
        CookingRecipe, CookingRecipeKind, CookingRecipeType, RECIPES_COOKING, RECIPES_CRAFTING,
        RECIPES_SMITHING_TRANSFORM, RECIPES_SMITHING_TRIM, RECIPES_STONECUTTING,
        is_vanilla_recipe_id,
    },
};
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
pub use pumpkin_protocol::codec::recipe::{
    DynamicFuel, DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe,
};
use pumpkin_util::PermissionLvl;
use rustc_hash::FxHashSet;

/// Normalizes a recipe identifier to `"minecraft:<path>"` when unqualified.
#[must_use]
pub fn normalize_recipe_id(id: &str) -> String {
    if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    }
}

/// Zero-clone snapshot of the disabled vanilla recipe mask.
#[derive(Clone, Default)]
pub struct DisabledVanillaRecipes {
    pub all_disabled: bool,
    pub disabled_ids: Arc<FxHashSet<String>>,
}

impl DisabledVanillaRecipes {
    /// Returns whether the normalized vanilla recipe ID (`"minecraft:<path>"`) is disabled.
    #[must_use]
    pub fn is_disabled(&self, recipe_id: &str) -> bool {
        if self.all_disabled {
            return true;
        }
        if self.disabled_ids.is_empty() {
            return false;
        }
        self.disabled_ids.contains(recipe_id)
    }

    /// Returns whether any vanilla recipe is currently disabled.
    #[must_use]
    pub fn has_any_disabled(&self) -> bool {
        self.all_disabled || !self.disabled_ids.is_empty()
    }
}

/// Category/kind of a dynamic recipe for inspection queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DynamicRecipeKind {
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

/// Summary metadata for a registered dynamic recipe.
#[derive(Clone)]
pub struct DynamicRecipeInfo {
    pub id: String,
    pub kind: DynamicRecipeKind,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub permission: Option<String>,
    pub output: Option<ItemStack>,
}

impl DynamicRecipeInfo {
    fn from_dynamic(owner: Option<String>, recipe: &DynamicRecipe) -> Option<Self> {
        let id = recipe.recipe_id()?.to_string();
        let kind = match recipe {
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped { .. }) => {
                DynamicRecipeKind::Shaped
            }
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless { .. }) => {
                DynamicRecipeKind::Shapeless
            }
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Transmute { .. }) => {
                DynamicRecipeKind::Transmute
            }
            DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(_)) => {
                DynamicRecipeKind::CookingSmelting
            }
            DynamicRecipe::Cooking(OwnedCookingRecipeType::Blasting(_)) => {
                DynamicRecipeKind::CookingBlasting
            }
            DynamicRecipe::Cooking(OwnedCookingRecipeType::Smoking(_)) => {
                DynamicRecipeKind::CookingSmoking
            }
            DynamicRecipe::Cooking(OwnedCookingRecipeType::CampfireCooking(_)) => {
                DynamicRecipeKind::CookingCampfire
            }
            DynamicRecipe::Stonecutting(_) => DynamicRecipeKind::Stonecutting,
            DynamicRecipe::SmithingTransform(_) => DynamicRecipeKind::SmithingTransform,
            DynamicRecipe::SmithingTrim(_) => DynamicRecipeKind::SmithingTrim,
            DynamicRecipe::Brewing(_) => DynamicRecipeKind::Brewing,
            DynamicRecipe::SpecialCrafting(_) => return None,
        };
        Some(Self {
            id,
            kind,
            owner,
            group: recipe.group().map(str::to_owned),
            permission: recipe.permission().map(str::to_owned),
            output: recipe.output_stack(),
        })
    }
}

/// Player-scoped [`RecipeProvider`] that checks dynamic recipe permissions against
/// `Server::permission_manager` without invoking plugin callbacks while inventory locks are held.
pub struct PlayerRecipeProvider {
    recipe_manager: Arc<RecipeManager>,
    server: Weak<crate::server::Server>,
    player_uuid: uuid::Uuid,
    player: Option<Weak<crate::entity::player::Player>>,
}

impl PlayerRecipeProvider {
    #[must_use]
    pub fn for_player(
        server: &crate::server::Server,
        player: &Arc<crate::entity::player::Player>,
    ) -> Arc<Self> {
        Arc::new(Self {
            recipe_manager: server.recipe_manager.clone(),
            server: player.world().server.clone(),
            player_uuid: player.gameprofile.id,
            player: Some(Arc::downgrade(player)),
        })
    }

    #[must_use]
    pub fn for_uuid(server: &Arc<crate::server::Server>, player_uuid: uuid::Uuid) -> Arc<Self> {
        Arc::new(Self {
            recipe_manager: server.recipe_manager.clone(),
            server: Arc::downgrade(server),
            player_uuid,
            player: None,
        })
    }
}

impl RecipeProvider for PlayerRecipeProvider {
    fn get_dynamic_recipes(&self) -> Arc<[DynamicRecipe]> {
        self.recipe_manager.get_dynamic_recipes_internal()
    }

    fn get_dynamic_fuels(&self) -> Arc<[DynamicFuel]> {
        self.recipe_manager.get_dynamic_fuels_internal()
    }

    fn has_permission(&self, permission: &str) -> bool {
        let Some(server) = self.server.upgrade() else {
            return false;
        };
        let level = self
            .player
            .as_ref()
            .and_then(Weak::upgrade)
            .or_else(|| server.get_player_by_uuid(self.player_uuid))
            .map_or(PermissionLvl::Zero, |p| p.permission_lvl.load());
        server
            .permission_manager
            .has_permission(&self.player_uuid, permission, level)
    }

    fn is_vanilla_recipe_disabled(&self, recipe_id: &str) -> bool {
        self.recipe_manager.is_vanilla_recipe_disabled(recipe_id)
    }
}

/// Returns whether `player` has permission to use `recipe`.
#[must_use]
pub fn can_player_use_dynamic_recipe(
    recipe: &DynamicRecipe,
    server: &crate::server::Server,
    player: &crate::entity::player::Player,
) -> bool {
    recipe.permission().is_none_or(|perm| {
        server.permission_manager.has_permission(
            &player.gameprofile.id,
            perm,
            player.permission_lvl.load(),
        )
    })
}

/// Returns a per-index visibility mask for `dynamic_recipes` when any recipe requires a permission,
/// or `None` when every recipe is unconditionally visible.
#[must_use]
pub fn dynamic_recipe_visibility_for_player(
    dynamic_recipes: &[DynamicRecipe],
    server: &crate::server::Server,
    player: &crate::entity::player::Player,
) -> Option<Vec<bool>> {
    if !dynamic_recipes.iter().any(|r| r.permission().is_some()) {
        return None;
    }
    let level = player.permission_lvl.load();
    Some(
        dynamic_recipes
            .iter()
            .map(|r| {
                r.permission().is_none_or(|perm| {
                    server
                        .permission_manager
                        .has_permission(&player.gameprofile.id, perm, level)
                })
            })
            .collect(),
    )
}

/// Returns the subset of `dynamic_recipes` visible to `player`, borrowing the input slice
/// directly when no recipe requires a permission check.
#[must_use]
pub fn filter_dynamic_recipes_for_player<'a>(
    dynamic_recipes: &'a [DynamicRecipe],
    server: &crate::server::Server,
    player: &crate::entity::player::Player,
) -> Cow<'a, [DynamicRecipe]> {
    if !dynamic_recipes.iter().any(|r| r.permission().is_some()) {
        return Cow::Borrowed(dynamic_recipes);
    }
    let level = player.permission_lvl.load();
    let filtered: Vec<DynamicRecipe> = dynamic_recipes
        .iter()
        .filter(|r| {
            r.permission().is_none_or(|perm| {
                server
                    .permission_manager
                    .has_permission(&player.gameprofile.id, perm, level)
            })
        })
        .cloned()
        .collect();
    Cow::Owned(filtered)
}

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
    loaded_datapack_recipes: Vec<DynamicRecipe>,
    datapack_recipes: Vec<DynamicRecipe>,
    plugin_recipes: Vec<PluginRecipeEntry>,
    combined: Arc<[DynamicRecipe]>,
    plugin_fuels: Vec<PluginFuelEntry>,
    combined_fuels: Arc<[DynamicFuel]>,
    disabled_vanilla: FxHashSet<String>,
    all_vanilla_disabled: bool,
    disabled_vanilla_snapshot: DisabledVanillaRecipes,
}

impl Default for RecipeStore {
    fn default() -> Self {
        Self {
            loaded_datapack_recipes: Vec::new(),
            datapack_recipes: Vec::new(),
            plugin_recipes: Vec::new(),
            combined: Arc::from([]),
            plugin_fuels: Vec::new(),
            combined_fuels: Arc::from([]),
            disabled_vanilla: FxHashSet::default(),
            all_vanilla_disabled: false,
            disabled_vanilla_snapshot: DisabledVanillaRecipes::default(),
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

    fn rebuild_disabled_vanilla(&mut self) {
        self.disabled_vanilla_snapshot = DisabledVanillaRecipes {
            all_disabled: self.all_vanilla_disabled,
            disabled_ids: Arc::new(self.disabled_vanilla.clone()),
        };
    }
}

pub struct RecipeManager {
    store: RwLock<RecipeStore>,
    sync_batch: Mutex<(usize, bool)>,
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
            sync_batch: Mutex::new((0, false)),
        }
    }

    pub(crate) fn enter_sync_batch(&self) {
        let mut state = self
            .sync_batch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.0 += 1;
    }

    /// Leaves a sync batch scope and returns `true` if a deferred sync should now be flushed.
    pub(crate) fn leave_sync_batch(&self) -> bool {
        let mut state = self
            .sync_batch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.0 = state.0.saturating_sub(1);
        if state.0 == 0 {
            std::mem::take(&mut state.1)
        } else {
            false
        }
    }

    /// Marks a sync as pending and returns `true` if currently inside a sync batch.
    pub(crate) fn defer_sync_if_batched(&self) -> bool {
        let mut state = self
            .sync_batch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.0 > 0 {
            state.1 = true;
            true
        } else {
            false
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
        if let Some(new_id) = recipe.recipe_id().map(normalize_recipe_id)
            && let Some(existing) = store.plugin_recipes.iter_mut().find(|entry| {
                entry.owner == owner
                    && entry.recipe.recipe_id().map(normalize_recipe_id).as_deref()
                        == Some(new_id.as_str())
            })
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
        store.loaded_datapack_recipes.clone_from(&new_recipes);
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
        let normalized = normalize_recipe_id(recipe_id);
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = store.plugin_recipes.len();
        store.plugin_recipes.retain(|entry| {
            let id_matches = entry
                .recipe
                .recipe_id()
                .is_some_and(|rid| normalize_recipe_id(rid) == normalized);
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

    /// Returns a zero-clone snapshot of the disabled vanilla recipe mask.
    #[must_use]
    pub fn get_disabled_vanilla_recipes(&self) -> DisabledVanillaRecipes {
        self.store
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .disabled_vanilla_snapshot
            .clone()
    }

    /// Returns whether the vanilla recipe identified by `id` is currently disabled.
    #[must_use]
    pub fn is_vanilla_recipe_disabled(&self, id: &str) -> bool {
        let normalized = normalize_recipe_id(id);
        let store = self
            .store
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.all_vanilla_disabled || store.disabled_vanilla.contains(&normalized)
    }

    /// Disables a known vanilla recipe by ID. Returns `true` if it was newly disabled.
    #[must_use]
    pub fn disable_vanilla_recipe(&self, id: &str) -> bool {
        let normalized = normalize_recipe_id(id);
        if !is_vanilla_recipe_id(&normalized) {
            return false;
        }
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if store.all_vanilla_disabled {
            return false;
        }
        if store.disabled_vanilla.insert(normalized) {
            store.rebuild_disabled_vanilla();
            true
        } else {
            false
        }
    }

    /// Re-enables a previously disabled vanilla recipe by ID. Returns `true` if its state changed.
    #[must_use]
    pub fn enable_vanilla_recipe(&self, id: &str) -> bool {
        let normalized = normalize_recipe_id(id);
        if !is_vanilla_recipe_id(&normalized) {
            return false;
        }
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if store.all_vanilla_disabled {
            store.disabled_vanilla.clear();
            for r in RECIPES_CRAFTING {
                if r.recipe_id() != normalized {
                    store.disabled_vanilla.insert(r.recipe_id().to_string());
                }
            }
            for r in RECIPES_COOKING {
                if r.recipe_id() != normalized {
                    store.disabled_vanilla.insert(r.recipe_id().to_string());
                }
            }
            for r in RECIPES_STONECUTTING {
                if r.recipe_id != normalized {
                    store.disabled_vanilla.insert(r.recipe_id.to_string());
                }
            }
            for r in RECIPES_SMITHING_TRIM {
                if r.recipe_id != normalized {
                    store.disabled_vanilla.insert(r.recipe_id.to_string());
                }
            }
            for r in RECIPES_SMITHING_TRANSFORM {
                if r.recipe_id != normalized {
                    store.disabled_vanilla.insert(r.recipe_id.to_string());
                }
            }
            store.all_vanilla_disabled = false;
            store.rebuild_disabled_vanilla();
            return true;
        }
        if store.disabled_vanilla.remove(&normalized) {
            store.rebuild_disabled_vanilla();
            true
        } else {
            false
        }
    }

    /// Disables all vanilla recipes and clears all dynamic recipes and custom fuels.
    pub fn clear_all_recipes(&self) {
        let mut store = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.datapack_recipes.clear();
        store.plugin_recipes.clear();
        store.combined = Arc::from([]);
        store.plugin_fuels.clear();
        store.combined_fuels = Arc::from([]);
        store.disabled_vanilla.clear();
        store.all_vanilla_disabled = true;
        store.rebuild_disabled_vanilla();
    }

    /// Re-enables all vanilla recipes and restores the loaded datapack recipes.
    pub fn reset_vanilla_recipes(&self) {
        let mut guard = self
            .store
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = &mut *guard;
        store
            .datapack_recipes
            .clone_from(&store.loaded_datapack_recipes);
        store.disabled_vanilla.clear();
        store.all_vanilla_disabled = false;
        store.rebuild();
        store.rebuild_disabled_vanilla();
    }

    /// Returns whether `id` matches an active (non-disabled) vanilla recipe or a registered
    /// dynamic recipe.
    #[must_use]
    pub fn recipe_exists(&self, id: &str) -> bool {
        let normalized = normalize_recipe_id(id);
        let (disabled, dynamic) = {
            let store = self
                .store
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                store.disabled_vanilla_snapshot.clone(),
                Arc::clone(&store.combined),
            )
        };
        if !disabled.is_disabled(&normalized) && is_vanilla_recipe_id(&normalized) {
            return true;
        }
        dynamic.iter().any(|r| {
            r.recipe_id()
                .is_some_and(|rid| normalize_recipe_id(rid) == normalized)
        })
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

    /// Looks up a single registered dynamic recipe by its ID.
    #[must_use]
    pub fn get_recipe_info(&self, id: &str) -> Option<DynamicRecipeInfo> {
        let normalized = normalize_recipe_id(id);
        let store = self
            .store
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in &store.plugin_recipes {
            if entry
                .recipe
                .recipe_id()
                .is_some_and(|rid| normalize_recipe_id(rid) == normalized)
            {
                return DynamicRecipeInfo::from_dynamic(entry.owner.clone(), &entry.recipe);
            }
        }
        for recipe in &store.datapack_recipes {
            if recipe
                .recipe_id()
                .is_some_and(|rid| normalize_recipe_id(rid) == normalized)
            {
                return DynamicRecipeInfo::from_dynamic(None, recipe);
            }
        }
        None
    }

    /// Lists all registered dynamic recipes whose output matches `item`.
    #[must_use]
    pub fn get_recipes_for(&self, item: &Item) -> Vec<DynamicRecipeInfo> {
        let store = self
            .store
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut results = Vec::new();
        for recipe in &store.datapack_recipes {
            if let Some(info) = DynamicRecipeInfo::from_dynamic(None, recipe)
                && info
                    .output
                    .as_ref()
                    .is_some_and(|out| !out.is_empty() && out.item.id == item.id)
            {
                results.push(info);
            }
        }
        for entry in &store.plugin_recipes {
            if let Some(info) = DynamicRecipeInfo::from_dynamic(entry.owner.clone(), &entry.recipe)
                && info
                    .output
                    .as_ref()
                    .is_some_and(|out| !out.is_empty() && out.item.id == item.id)
            {
                results.push(info);
            }
        }
        results
    }

    /// Lists all registered dynamic recipes (datapack + plugin).
    #[must_use]
    pub fn list_recipes(&self) -> Vec<DynamicRecipeInfo> {
        let store = self
            .store
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut results =
            Vec::with_capacity(store.datapack_recipes.len() + store.plugin_recipes.len());
        for recipe in &store.datapack_recipes {
            if let Some(info) = DynamicRecipeInfo::from_dynamic(None, recipe) {
                results.push(info);
            }
        }
        for entry in &store.plugin_recipes {
            if let Some(info) = DynamicRecipeInfo::from_dynamic(entry.owner.clone(), &entry.recipe)
            {
                results.push(info);
            }
        }
        results
    }

    /// Looks up a cooking recipe for `item` and `kind` across static vanilla data and dynamic recipes.
    #[must_use]
    pub fn find_cooking_recipe(
        &self,
        item: &Item,
        kind: &CookingRecipeKind,
    ) -> Option<ResolvedCookingRecipe> {
        let static_item = Item::from_id(item.id)?;
        self.find_cooking_recipe_for_stack(&ItemStack::new(1, static_item), kind)
    }

    /// Looks up a cooking recipe for `stack` and `kind`, supporting component-aware dynamic ingredients.
    #[must_use]
    pub fn find_cooking_recipe_for_stack(
        &self,
        stack: &ItemStack,
        kind: &CookingRecipeKind,
    ) -> Option<ResolvedCookingRecipe> {
        if stack.is_empty() {
            return None;
        }

        // Check component-aware dynamic recipes first so Exact/CustomData overrides can specialize
        // over a plain vanilla item match, then fall back to vanilla and item-based dynamic recipes.
        let dynamic = self.get_dynamic_recipes_internal();
        for recipe in dynamic.iter() {
            if let Some(cooking) = match_dynamic_cooking(recipe, kind)
                && cooking.ingredient.is_component_aware()
                && cooking.ingredient.match_stack(stack)
                && let Some(resolved) = ResolvedCookingRecipe::from_dynamic(cooking)
            {
                return Some(resolved);
            }
        }

        let disabled_vanilla = self.get_disabled_vanilla_recipes();
        if let Some(vanilla) = RECIPES_COOKING.iter().find_map(|recipe| {
            let ((CookingRecipeType::Blasting(cooking_recipe), CookingRecipeKind::Blasting)
            | (CookingRecipeType::Smelting(cooking_recipe), CookingRecipeKind::Smelting)
            | (CookingRecipeType::Smoking(cooking_recipe), CookingRecipeKind::Smoking)
            | (
                CookingRecipeType::CampfireCooking(cooking_recipe),
                CookingRecipeKind::CampfireCooking,
            )) = (recipe, kind)
            else {
                return None;
            };
            (!disabled_vanilla.is_disabled(cooking_recipe.recipe_id)
                && cooking_recipe.ingredient.match_item(stack.item))
            .then_some(cooking_recipe)
        }) && let Some(resolved) = ResolvedCookingRecipe::from_vanilla(vanilla)
        {
            return Some(resolved);
        }

        for recipe in dynamic.iter() {
            if let Some(cooking) = match_dynamic_cooking(recipe, kind)
                && !cooking.ingredient.is_component_aware()
                && cooking.ingredient.match_stack(stack)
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

    /// Looks up the burn ticks of a component-aware custom fuel (`Exact`, `ExactOneOf`, or
    /// `CustomData`) for `stack`, allowing component-specific overrides to take precedence over
    /// plain vanilla `CookingFuelImpl`.
    #[must_use]
    pub fn get_component_fuel_burn_ticks_for_stack(&self, stack: &ItemStack) -> Option<u32> {
        if stack.is_empty() {
            return None;
        }
        self.get_dynamic_fuels_internal()
            .iter()
            .find(|fuel| fuel.ingredient.is_component_aware() && fuel.ingredient.match_stack(stack))
            .map(|fuel| fuel.burn_ticks)
    }

    /// Looks up the burn ticks of a custom registered fuel for `stack` (component-aware).
    #[must_use]
    pub fn get_fuel_burn_ticks_for_stack(&self, stack: &ItemStack) -> Option<u32> {
        if stack.is_empty() {
            return None;
        }
        self.get_dynamic_fuels_internal()
            .iter()
            .find(|fuel| fuel.ingredient.match_stack(stack))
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

    fn is_vanilla_recipe_disabled(&self, recipe_id: &str) -> bool {
        Self::is_vanilla_recipe_disabled(self, recipe_id)
    }
}

const fn match_dynamic_cooking<'a>(
    recipe: &'a DynamicRecipe,
    kind: &CookingRecipeKind,
) -> Option<&'a OwnedCookingRecipe> {
    match (recipe, kind) {
        (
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
        ) => Some(cooking),
        _ => None,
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
            remainders: Vec::new(),
            permission: None,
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
                permission: None,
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

    #[test]
    fn recipe_query_and_inspection_api() {
        let manager = RecipeManager::new();
        manager.add_plugin_recipe(
            Some("my_plugin".to_string()),
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
                recipe_id: Some("my_plugin:ruby_gem".to_string()),
                category: RecipeCategoryTypes::Misc,
                group: Some("gems".to_string()),
                show_notification: true,
                ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:stick".to_string())],
                result: OwnedRecipeResult::from_id_count("minecraft:diamond".to_string(), 1),
                remainders: Vec::new(),
                permission: Some("my_plugin.craft".to_string()),
            }),
        );
        manager.add_plugin_recipe(
            Some("other".to_string()),
            DynamicRecipe::Stonecutting(pumpkin_protocol::codec::recipe::OwnedStonecutterRecipe {
                recipe_id: "other:cut_emerald".to_string(),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:stone".to_string()),
                result: OwnedRecipeResult::from_id_count("minecraft:emerald".to_string(), 1),
                permission: None,
            }),
        );

        let info = manager
            .get_recipe_info("my_plugin:ruby_gem")
            .expect("recipe should exist");
        assert_eq!(info.kind, DynamicRecipeKind::Shapeless);
        assert_eq!(info.owner.as_deref(), Some("my_plugin"));
        assert_eq!(info.group.as_deref(), Some("gems"));
        assert_eq!(info.permission.as_deref(), Some("my_plugin.craft"));
        assert_eq!(
            info.output.as_ref().map(|s| s.item.id),
            Some(Item::DIAMOND.id)
        );
        assert!(manager.get_recipe_info("missing:id").is_none());

        let for_diamond = manager.get_recipes_for(&Item::DIAMOND);
        assert_eq!(for_diamond.len(), 1);
        assert_eq!(for_diamond[0].id, "my_plugin:ruby_gem");

        assert_eq!(manager.list_recipes().len(), 2);
    }

    #[test]
    fn vanilla_recipe_masking_blocks_crafting_cooking_and_restores_on_enable_and_reset() {
        use pumpkin_inventory::crafting::crafting_screen_handler::CraftingTableScreenHandler;
        use pumpkin_inventory::entity_equipment::EntityEquipment;
        use pumpkin_inventory::player::player_inventory::PlayerInventory;
        use pumpkin_inventory::screen_handler::ScreenHandler;
        use pumpkin_inventory::slot::Slot;

        let manager = Arc::new(RecipeManager::new());
        let provider: Arc<dyn RecipeProvider> = manager.clone();

        // Crafting table: 2 oak planks vertically -> 4 sticks ("minecraft:stick")
        let player_inv = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(rustc_hash::FxHashMap::default()),
        ));
        let table = CraftingTableScreenHandler::new(1, &player_inv, Some(provider));
        table.get_behaviour().slots[1].set_stack(ItemStack::new(1, &Item::OAK_PLANKS));
        table.get_behaviour().slots[4].set_stack(ItemStack::new(1, &Item::OAK_PLANKS));
        table.result_slot.refill_output();
        assert_eq!(table.result_slot.get_stack().item.id, Item::STICK.id);

        // Disable "stick" (unqualified) -> normalizes to "minecraft:stick" and blocks crafting.
        assert!(manager.disable_vanilla_recipe("stick"));
        assert!(!manager.disable_vanilla_recipe("minecraft:stick"));
        assert!(manager.is_vanilla_recipe_disabled("minecraft:stick"));
        table.result_slot.refill_output();
        assert!(table.result_slot.get_stack().is_empty());

        // Re-enable restores crafting.
        assert!(manager.enable_vanilla_recipe("minecraft:stick"));
        assert!(!manager.is_vanilla_recipe_disabled("stick"));
        table.result_slot.refill_output();
        assert_eq!(table.result_slot.get_stack().item.id, Item::STICK.id);

        // Unknown vanilla recipe ID returns false.
        assert!(!manager.disable_vanilla_recipe("minecraft:nonexistent_recipe_xyz"));

        // Cooking: disabling iron_ingot_from_smelting_raw_iron blocks smelting raw iron.
        let smelting = manager
            .find_cooking_recipe(&Item::RAW_IRON, &CookingRecipeKind::Smelting)
            .expect("raw iron should smelt in vanilla");
        assert!(manager.disable_vanilla_recipe(&smelting.recipe_id));
        assert!(
            manager
                .find_cooking_recipe(&Item::RAW_IRON, &CookingRecipeKind::Smelting)
                .is_none()
        );

        // clear_all_recipes disables all vanilla recipes and clears dynamic recipes.
        manager.add_plugin_recipe(Some("p".to_string()), shapeless("p:custom"));
        manager.clear_all_recipes();
        assert!(manager.list_recipes().is_empty());
        assert!(manager.is_vanilla_recipe_disabled("minecraft:stick"));
        table.result_slot.refill_output();
        assert!(table.result_slot.get_stack().is_empty());

        // Enabling one recipe after clear_all_recipes enables only that recipe.
        assert!(manager.enable_vanilla_recipe("minecraft:stick"));
        assert!(!manager.is_vanilla_recipe_disabled("minecraft:stick"));
        assert!(manager.is_vanilla_recipe_disabled(&smelting.recipe_id));
        table.result_slot.refill_output();
        assert_eq!(table.result_slot.get_stack().item.id, Item::STICK.id);

        // reset_vanilla_recipes restores all vanilla recipes.
        manager.reset_vanilla_recipes();
        assert!(!manager.is_vanilla_recipe_disabled(&smelting.recipe_id));
        assert!(
            manager
                .find_cooking_recipe(&Item::RAW_IRON, &CookingRecipeKind::Smelting)
                .is_some()
        );
    }
}
