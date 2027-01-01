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

    pub(crate) fn recipe_book_highlights(&self) -> BTreeSet<String> {
        self.recipe_book_highlights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn remove_recipe_highlight(&self, recipe: &str) {
        self.recipe_book_highlights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(recipe);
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
        let mut learned = BTreeSet::new();
        for recipe in recipes {
            let key = recipe.to_string();
            let mut known = self
                .known_recipes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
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
            if is_special {
                continue;
            }
            known.insert(key.clone());
            drop(known);
            self.recipe_book_highlights
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key.clone());
            learned.insert(key.clone());
            self.trigger_recipe_unlocked(&key);
        }
        let count = learned.len();
        if !learned.is_empty() && server.advanced_config.recipe.send_recipes {
            let resources = server.advancement_manager.definitions.load_full();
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
        if !removed.is_empty() {
            let mut highlights = self
                .recipe_book_highlights
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for key in &removed {
                highlights.remove(key);
            }
        }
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
        book.put_list(
            "toBeDisplayed",
            self.recipe_book_highlights()
                .into_iter()
                .map(|key| NbtTag::String(key.into()))
                .collect(),
        );
        nbt.put_compound("recipeBook", book);
    }

    pub(super) fn read_recipe_book(&self, nbt: &NbtCompound) {
        let read_recipes = |key: &str| -> BTreeSet<String> {
            nbt.get_compound("recipeBook")
                .and_then(|book| book.get_list(key))
                .into_iter()
                .flatten()
                .filter_map(|entry| Identifier::parse(entry.extract_string()?).ok())
                .map(|recipe| recipe.to_string())
                .collect()
        };
        *self
            .known_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = read_recipes("recipes");
        *self
            .recipe_book_highlights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = read_recipes("toBeDisplayed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datapack::resource_snapshot::ResourceSnapshot;
    use crate::entity::ai::test_support as ai_test_support;
    use pumpkin_data::advancement_definition::{AdvancementDefinition, AdvancementDefinitions};
    use pumpkin_data::dimension::Dimension;
    use std::sync::Arc;

    #[tokio::test]
    #[expect(
        clippy::await_holding_lock,
        reason = "the advancements guard is dropped before the server shutdown await"
    )]
    async fn award_recipes_unlocks_each_recipe_before_the_next_trigger()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = ai_test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) =
            ai_test_support::java_sound_recipient(&server, &world, "RecipeOrder")?;
        let id = Identifier::parse("example:recipe_order")?;
        let definition = Arc::new(AdvancementDefinition::decode(
            id.clone(),
            r#"{
                "criteria": {
                    "learned": {
                        "trigger": "recipe_unlocked",
                        "conditions": {
                            "recipes": "minecraft:stick",
                            "player": {
                                "type": "minecraft:entity_properties",
                                "entity": "this",
                                "predicate": {
                                    "minecraft:type_specific/player": {
                                        "recipes": {"minecraft:crafting_table": false}
                                    }
                                }
                            }
                        }
                    }
                }
            }"#,
        )?);
        let mut resources = ResourceSnapshot::from(AdvancementDefinitions::new(
            std::iter::once((id.clone(), definition)).collect(),
        ));
        resources.insert_runtime_entry("minecraft:recipe", Identifier::vanilla_static("stick"));
        resources.insert_runtime_entry(
            "minecraft:recipe",
            Identifier::vanilla_static("crafting_table"),
        );
        let resources = Arc::new(resources);
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(resources.clone());
        drop(state);

        assert_eq!(
            player.award_recipes_in_snapshot(
                [
                    Identifier::vanilla_static("stick"),
                    Identifier::vanilla_static("crafting_table"),
                ],
                &resources,
            ),
            2
        );
        assert!(
            player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .progress
                .map[&id]
                .is_done()
        );
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn recipe_book_highlights_survive_save_and_load() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = ai_test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = ai_test_support::java_sound_recipient(&server, &world, "Highlights")?;
        let mut resources = ResourceSnapshot::default();
        resources.insert_runtime_entry("minecraft:recipe", Identifier::vanilla_static("stick"));
        let resources = Arc::new(resources);

        assert_eq!(
            player.award_recipes_in_snapshot(
                std::iter::once(Identifier::vanilla_static("stick")),
                &resources,
            ),
            1
        );
        assert!(player.recipe_book_highlights().contains("minecraft:stick"));
        let mut nbt = NbtCompound::new();
        player.write_recipe_book(&mut nbt);
        assert_eq!(
            player.revoke_recipes(std::iter::once(Identifier::vanilla_static("stick"))),
            1
        );
        assert!(player.recipe_book_highlights().is_empty());

        player.read_recipe_book(&nbt);
        assert!(player.knows_recipe("minecraft:stick"));
        assert!(player.recipe_book_highlights().contains("minecraft:stick"));
        server.stop();
        server.shutdown().await;
        Ok(())
    }
}
