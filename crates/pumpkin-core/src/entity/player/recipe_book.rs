use crate::entity::player::Player;
use pumpkin_data::recipes::{CRAFTING_RECIPE_IDS, CraftingRecipeTypes, RECIPES_CRAFTING};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{
    VarInt,
    codec::recipe::DynamicRecipe,
    java::client::play::{CRecipeBookAdd, CRecipeBookRemove, display_recipe_keys},
};
use pumpkin_util::identifier::Identifier;
use std::collections::BTreeSet;

impl Player {
    pub(crate) fn knows_recipe(&self, key: &str) -> bool {
        self.known_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(key)
    }

    pub(crate) fn known_recipes(&self) -> BTreeSet<String> {
        self.known_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn award_recipes(&self, recipes: impl IntoIterator<Item = Identifier>) -> usize {
        let Some(server) = self.world().server.upgrade() else {
            return 0;
        };
        let resources = server.advancement_manager.definitions.load_full();
        self.award_recipes_in_snapshot(recipes, &resources)
    }

    pub(crate) fn award_recipes_in_snapshot(
        &self,
        recipes: impl IntoIterator<Item = Identifier>,
        resources: &crate::data::datapack::resource_snapshot::ResourceSnapshot,
    ) -> usize {
        let Some(server) = self.world().server.upgrade() else {
            return 0;
        };
        let mut learned = Vec::new();
        {
            let mut known = self
                .known_recipes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for recipe in recipes {
                let key = recipe.to_string();
                if !resources.contains_registry_entry("minecraft:recipe", &recipe)
                    || known.contains(&key)
                {
                    continue;
                }
                let is_special = resources
                    .recipes
                    .iter()
                    .find(|recipe| recipe.recipe_id() == Some(key.as_str()))
                    .map_or_else(
                        || {
                            CRAFTING_RECIPE_IDS
                                .iter()
                                .zip(RECIPES_CRAFTING)
                                .any(|(id, recipe)| {
                                    *id == key
                                        && matches!(
                                            recipe,
                                            CraftingRecipeTypes::CraftingSpecial(_)
                                                | CraftingRecipeTypes::CraftingDecoratedPot { .. }
                                        )
                                })
                        },
                        |recipe| matches!(recipe, DynamicRecipe::SpecialCrafting(_)),
                    );
                if !is_special {
                    known.insert(key.clone());
                    learned.push(key);
                }
            }
        }
        for key in &learned {
            self.trigger_recipe_unlocked(key);
        }
        let count = learned.len();
        if !learned.is_empty() && server.advanced_config.recipe.send_recipes {
            let resources = server.advancement_manager.definitions.load_full();
            let known = self.known_recipes();
            let learned = learned
                .into_iter()
                .filter(|key| known.contains(key))
                .collect();
            self.try_send_client_packet(&CRecipeBookAdd::for_keys(
                false,
                &resources.recipes,
                &learned,
            ));
        }
        count
    }

    pub(crate) fn revoke_recipes(&self, recipes: impl IntoIterator<Item = Identifier>) -> usize {
        let Some(server) = self.world().server.upgrade() else {
            return 0;
        };
        let removed: BTreeSet<_> = {
            let mut known = self
                .known_recipes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            recipes
                .into_iter()
                .map(|recipe| recipe.to_string())
                .filter(|key| known.remove(key))
                .collect()
        };
        if !removed.is_empty() && server.advanced_config.recipe.send_recipes {
            let resources = server.advancement_manager.definitions.load();
            let displays = display_recipe_keys(&resources.recipes)
                .zip(0..)
                .filter_map(|(key, index)| {
                    key.is_some_and(|key| removed.contains(key))
                        .then_some(VarInt(index))
                })
                .collect::<Vec<_>>();
            if !displays.is_empty() {
                self.try_send_client_packet(&CRecipeBookRemove::new(&displays));
            }
        }
        removed.len()
    }

    pub(super) fn write_recipe_book(&self, nbt: &mut NbtCompound) {
        let mut book = NbtCompound::new();
        book.put_list(
            "recipes",
            self.known_recipes()
                .into_iter()
                .map(|key| NbtTag::String(key.into()))
                .collect(),
        );
        book.put_list("toBeDisplayed", Vec::new());
        nbt.put_compound("recipeBook", book);
    }

    pub(super) fn read_recipe_book(&self, nbt: &NbtCompound) {
        let recipes = nbt
            .get_compound("recipeBook")
            .and_then(|book| book.get_list("recipes"))
            .into_iter()
            .flatten()
            .filter_map(|entry| Identifier::parse(entry.extract_string()?).ok())
            .map(|recipe| recipe.to_string())
            .collect();
        *self
            .known_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = recipes;
    }
}
