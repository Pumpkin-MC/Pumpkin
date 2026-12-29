use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_protocol::codec::recipe::{DynamicFuel, DynamicRecipe};
use rustc_hash::FxHashSet;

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

pub trait RecipeProvider: Send + Sync {
    fn get_dynamic_recipes(&self) -> Arc<[DynamicRecipe]>;

    fn get_disabled_vanilla_recipes(&self) -> DisabledVanillaRecipes {
        DisabledVanillaRecipes::default()
    }

    fn get_dynamic_fuels(&self) -> Arc<[DynamicFuel]> {
        Arc::from([])
    }

    fn get_fuel_burn_ticks(&self, item: &pumpkin_data::item::Item) -> Option<u32> {
        self.get_dynamic_fuels()
            .iter()
            .find(|fuel| fuel.ingredient.match_item(item))
            .map(|fuel| fuel.burn_ticks)
    }

    fn get_fuel_burn_ticks_for_stack(&self, stack: &ItemStack) -> Option<u32> {
        self.get_dynamic_fuels()
            .iter()
            .find(|fuel| fuel.ingredient.match_stack(stack))
            .map(|fuel| fuel.burn_ticks)
    }

    /// Returns whether the current viewer has `permission`.
    /// Non-player contexts (such as Crafter blocks) default to `false` so permission-gated
    /// recipes cannot be bypassed via automation.
    fn has_permission(&self, _permission: &str) -> bool {
        false
    }

    fn can_use_recipe(&self, permission: Option<&str>) -> bool {
        permission.is_none_or(|perm| self.has_permission(perm))
    }

    /// Returns whether the vanilla recipe identified by `recipe_id` (normalized as
    /// `"minecraft:<path>"`) has been disabled.
    fn is_vanilla_recipe_disabled(&self, _recipe_id: &str) -> bool {
        false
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

    #[must_use]
    pub fn match_stack(&self, stack: &ItemStack) -> bool {
        match self {
            Self::Vanilla(v) => !stack.is_empty() && v.match_item(stack.item),
            Self::Dynamic(d) => d.match_stack(stack),
        }
    }
}
