use crate::data::datapack::resource_snapshot::ResourceSnapshot;
use arc_swap::ArcSwap;
use std::sync::{Arc, RwLock};

use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
pub use pumpkin_protocol::codec::recipe::DynamicRecipe;

pub struct RecipeManager {
    dynamic_recipes: RwLock<Vec<DynamicRecipe>>,
    resources: RwLock<Option<Arc<ArcSwap<ResourceSnapshot>>>>,
}

impl Default for RecipeManager {
    fn default() -> Self {
        Self::new()
    }
}

fn canonicalize_recipe_ids(recipes: &mut [DynamicRecipe]) {
    use pumpkin_protocol::codec::recipe::{OwnedCookingRecipeType, OwnedCraftingRecipe};
    for recipe in recipes {
        let id = match recipe {
            DynamicRecipe::Crafting(
                OwnedCraftingRecipe::Shaped { recipe_id, .. }
                | OwnedCraftingRecipe::Shapeless { recipe_id, .. },
            ) => recipe_id.as_mut(),
            DynamicRecipe::Cooking(
                OwnedCookingRecipeType::Blasting(recipe)
                | OwnedCookingRecipeType::Smelting(recipe)
                | OwnedCookingRecipeType::Smoking(recipe)
                | OwnedCookingRecipeType::CampfireCooking(recipe),
            ) => Some(&mut recipe.recipe_id),
            DynamicRecipe::Brewing(recipe) => Some(&mut recipe.recipe_id),
            DynamicRecipe::Stonecutting(recipe) => Some(&mut recipe.recipe_id),
            DynamicRecipe::SmithingTransform(recipe) => Some(&mut recipe.recipe_id),
            DynamicRecipe::SmithingTrim(recipe) => Some(&mut recipe.recipe_id),
            DynamicRecipe::SpecialCrafting(recipe) => Some(&mut recipe.recipe_id),
        };
        if let Some(id) = id
            && !id.contains(':')
        {
            id.insert_str(0, "minecraft:");
        }
    }
}

impl RecipeManager {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            dynamic_recipes: RwLock::new(Vec::new()),
            resources: RwLock::new(None),
        }
    }

    pub(crate) fn bind_resources(&self, resources: Arc<ArcSwap<ResourceSnapshot>>) {
        *self
            .resources
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(resources);
    }

    fn update_recipes(&self, replace: bool, update: impl Fn(&mut Vec<DynamicRecipe>)) {
        let resources = self
            .resources
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(resources) = resources {
            resources.rcu(|old| {
                let mut next = (**old).clone();
                let mut recipes = next.recipes.to_vec();
                update(&mut recipes);
                canonicalize_recipe_ids(&mut recipes);
                next.recipes = recipes.into();
                let ids: std::collections::BTreeSet<_> = next
                    .recipes
                    .iter()
                    .filter_map(|recipe| {
                        recipe
                            .recipe_id()
                            .and_then(|id| pumpkin_util::identifier::Identifier::parse(id).ok())
                    })
                    .collect();
                if replace {
                    Arc::make_mut(&mut next.json)
                        .retain(|(registry, _), _| registry != "minecraft:recipe");
                }
                Arc::make_mut(&mut next.tags)
                    .iter_mut()
                    .filter(|((registry, _), _)| registry == "minecraft:recipe")
                    .for_each(|(_, entries)| entries.retain(|id| ids.contains(id)));
                Arc::make_mut(&mut next.registry_entries)
                    .insert("minecraft:recipe".to_owned(), ids);
                next
            });
        } else {
            let mut recipes = self
                .dynamic_recipes
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            update(&mut recipes);
            canonicalize_recipe_ids(&mut recipes);
        }
    }

    pub fn add_recipe(&self, recipe: DynamicRecipe) {
        self.update_recipes(false, move |recipes| recipes.push(recipe.clone()));
    }

    pub fn add_recipes(&self, new_recipes: impl IntoIterator<Item = DynamicRecipe>) {
        let new_recipes: Vec<_> = new_recipes.into_iter().collect();
        self.update_recipes(false, move |recipes| recipes.extend(new_recipes.clone()));
    }

    pub fn set_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        self.update_recipes(true, move |recipes| recipes.clone_from(&new_recipes));
    }

    pub fn clear(&self) {
        self.update_recipes(true, Vec::clear);
    }

    pub fn get_dynamic_recipes_internal(&self) -> Vec<DynamicRecipe> {
        let resources = self
            .resources
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(resources) = resources {
            return resources.load().recipes.to_vec();
        }
        self.dynamic_recipes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl RecipeProvider for RecipeManager {
    fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe> {
        self.get_dynamic_recipes_internal()
    }
}
