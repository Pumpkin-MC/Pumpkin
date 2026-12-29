use std::sync::RwLock;

use bytes::Bytes;
use pumpkin_data::loaded_tags;
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
pub use pumpkin_protocol::codec::recipe::DynamicRecipe;
use pumpkin_protocol::java::client::play::CRecipeBookAdd;
use pumpkin_protocol::ser::WritingError;

use crate::net::java::JavaClient;

struct RecipeManagerState {
    revision: u64,
    cached_tag_load: u64,
    dynamic_recipes: Vec<DynamicRecipe>,
    cached_recipe_book_add_replace: Option<Bytes>,
    cached_recipe_book_add_append: Option<Bytes>,
}

impl RecipeManagerState {
    const fn new() -> Self {
        Self {
            revision: 0,
            cached_tag_load: 0,
            dynamic_recipes: Vec::new(),
            cached_recipe_book_add_replace: None,
            cached_recipe_book_add_append: None,
        }
    }

    fn invalidate_packet_cache(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.cached_recipe_book_add_replace = None;
        self.cached_recipe_book_add_append = None;
    }
}

pub struct RecipeManager {
    state: RwLock<RecipeManagerState>,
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
            state: RwLock::new(RecipeManagerState::new()),
        }
    }

    pub fn add_recipe(&self, recipe: DynamicRecipe) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.dynamic_recipes.push(recipe);
        state.invalidate_packet_cache();
    }

    pub fn add_recipes(&self, new_recipes: impl IntoIterator<Item = DynamicRecipe>) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.invalidate_packet_cache();
        state.dynamic_recipes.extend(new_recipes);
    }

    pub fn set_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.dynamic_recipes = new_recipes;
        state.invalidate_packet_cache();
    }

    pub fn clear(&self) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.dynamic_recipes.clear();
        state.invalidate_packet_cache();
    }

    #[must_use]
    pub fn dynamic_recipe_count(&self) -> usize {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dynamic_recipes
            .len()
    }

    pub fn get_dynamic_recipes_internal(&self) -> Vec<DynamicRecipe> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dynamic_recipes
            .clone()
    }

    /// Returns the pre-encoded `CRecipeBookAdd` packet bytes together with the matching
    /// dynamic recipe count from the same snapshot, caching the encoded buffer until the
    /// dynamic recipe list or loaded item tags change.
    pub fn encoded_recipe_book_add_with_count(
        &self,
        replace: bool,
    ) -> Result<(Bytes, usize), WritingError> {
        let tag_load = loaded_tags::load_count();
        let (snapshot_revision, snapshot_recipes) = {
            let state = self
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.cached_tag_load == tag_load {
                let cached = if replace {
                    &state.cached_recipe_book_add_replace
                } else {
                    &state.cached_recipe_book_add_append
                };
                if let Some(bytes) = cached {
                    return Ok((bytes.clone(), state.dynamic_recipes.len()));
                }
            }
            (state.revision, state.dynamic_recipes.clone())
        };

        let packet = CRecipeBookAdd::new(replace, &snapshot_recipes);
        let encoded = JavaClient::encode_packet(&packet)?;
        let count = snapshot_recipes.len();

        if loaded_tags::load_count() != tag_load {
            return Ok((encoded, count));
        }

        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.revision == snapshot_revision && tag_load >= state.cached_tag_load {
            if tag_load > state.cached_tag_load {
                state.cached_tag_load = tag_load;
                state.cached_recipe_book_add_replace = None;
                state.cached_recipe_book_add_append = None;
            }
            let slot = if replace {
                &mut state.cached_recipe_book_add_replace
            } else {
                &mut state.cached_recipe_book_add_append
            };
            return Ok((slot.get_or_insert(encoded).clone(), count));
        }
        Ok((encoded, count))
    }

    /// Returns the pre-encoded `CRecipeBookAdd` packet bytes for all vanilla and dynamic recipes,
    /// caching the encoded buffer until the dynamic recipe list or loaded item tags change.
    pub fn encoded_recipe_book_add(&self, replace: bool) -> Result<Bytes, WritingError> {
        self.encoded_recipe_book_add_with_count(replace)
            .map(|(bytes, _)| bytes)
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
    use crate::test_support::{ChangedTags, runs_alone};
    use pumpkin_data::recipes::RecipeCategoryTypes;
    use pumpkin_data::tag::{Item as ItemTag, RegistryKey};
    use pumpkin_protocol::codec::recipe::{
        OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult,
    };

    fn sample_dynamic_recipe(id: &str) -> DynamicRecipe {
        DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
            recipe_id: Some(id.to_string()),
            category: RecipeCategoryTypes::Misc,
            group: None,
            ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:stick".to_string())],
            result: OwnedRecipeResult {
                item_id: "minecraft:torch".to_string(),
                count: 1,
            },
        })
    }

    #[test]
    fn cached_recipe_book_add_matches_fresh_encoding_and_reuses_buffer() {
        let manager = RecipeManager::new();

        for replace in [true, false] {
            let first = manager.encoded_recipe_book_add(replace).unwrap();
            let second = manager.encoded_recipe_book_add(replace).unwrap();
            let expected = JavaClient::encode_packet(&CRecipeBookAdd::new(replace, &[])).unwrap();

            assert_eq!(first, expected);
            assert_eq!(second, expected);
            assert_eq!(first.as_ptr(), second.as_ptr());
        }
    }

    #[test]
    fn recipe_mutations_invalidate_cached_recipe_book_add() {
        let manager = RecipeManager::new();
        let baseline = manager.encoded_recipe_book_add(true).unwrap();

        let r1 = sample_dynamic_recipe("test:custom_a");
        manager.add_recipe(r1.clone());
        let (after_add, add_count) = manager.encoded_recipe_book_add_with_count(true).unwrap();
        let r1_slice = std::slice::from_ref(&r1);
        let expected_after_add =
            JavaClient::encode_packet(&CRecipeBookAdd::new(true, r1_slice)).unwrap();
        assert_eq!(add_count, 1);
        assert_eq!(after_add, expected_after_add);
        assert_ne!(after_add, baseline);

        let r2 = sample_dynamic_recipe("test:custom_b");
        let (before_extend, before_extend_count) =
            manager.encoded_recipe_book_add_with_count(false).unwrap();
        assert_eq!(before_extend_count, 1);
        manager.add_recipes([r2.clone()]);
        let (after_extend, extend_count) =
            manager.encoded_recipe_book_add_with_count(false).unwrap();
        let expected_after_extend =
            JavaClient::encode_packet(&CRecipeBookAdd::new(false, &[r1, r2.clone()])).unwrap();
        assert_eq!(extend_count, 2);
        assert_eq!(after_extend, expected_after_extend);
        assert_ne!(after_extend, before_extend);

        let before_set = manager.encoded_recipe_book_add(true).unwrap();
        manager.set_recipes(vec![r2.clone()]);
        let after_set = manager.encoded_recipe_book_add(true).unwrap();
        let expected_after_set =
            JavaClient::encode_packet(&CRecipeBookAdd::new(true, &[r2])).unwrap();
        assert_eq!(after_set, expected_after_set);
        assert_ne!(after_set, before_set);

        manager.clear();
        let after_clear = manager.encoded_recipe_book_add(true).unwrap();
        assert_eq!(after_clear, baseline);
        assert_ne!(after_clear, after_set);
    }

    #[test]
    fn tag_reload_invalidates_cached_recipe_book_add() {
        if !runs_alone() {
            return;
        }

        let manager = RecipeManager::new();
        let before_replace = manager.encoded_recipe_book_add(true).unwrap();
        let before_append = manager.encoded_recipe_book_add(false).unwrap();

        let tags = ChangedTags::load(RegistryKey::Item, &[(&ItemTag::MINECRAFT_PLANKS, &[])]);
        for (replace, before) in [(true, &before_replace), (false, &before_append)] {
            let after = manager.encoded_recipe_book_add(replace).unwrap();
            let expected = JavaClient::encode_packet(&CRecipeBookAdd::new(replace, &[])).unwrap();
            assert_eq!(after, expected);
            assert_ne!(after, *before);
        }
        drop(tags);

        assert_eq!(
            manager.encoded_recipe_book_add(true).unwrap(),
            before_replace
        );
        assert_eq!(
            manager.encoded_recipe_book_add(false).unwrap(),
            before_append
        );
    }
}
