use std::sync::{Mutex, PoisonError, RwLock};

use crate::net::java::JavaClient;
use bytes::Bytes;
use pumpkin_protocol::{java::client::play::CRecipeBookAdd, ser::WritingError};

use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
pub use pumpkin_protocol::codec::recipe::DynamicRecipe;

pub struct RecipeManager {
    recipes: RwLock<Recipes>,
}

struct Recipes {
    dynamic: Vec<DynamicRecipe>,
    book: Mutex<Option<(u64, Bytes)>>,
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
            recipes: RwLock::new(Recipes {
                dynamic: Vec::new(),
                book: Mutex::new(None),
            }),
        }
    }

    fn update(&self, edit: impl FnOnce(&mut Vec<DynamicRecipe>)) {
        let mut recipes = self.recipes.write().unwrap_or_else(PoisonError::into_inner);
        *recipes
            .book
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
        edit(&mut recipes.dynamic);
    }

    pub fn add_recipe(&self, recipe: DynamicRecipe) {
        self.update(|recipes| recipes.push(recipe));
    }

    pub fn add_recipes(&self, new_recipes: impl IntoIterator<Item = DynamicRecipe>) {
        self.update(|recipes| recipes.extend(new_recipes));
    }

    pub fn set_recipes(&self, new_recipes: Vec<DynamicRecipe>) {
        self.update(|recipes| *recipes = new_recipes);
    }

    pub fn clear(&self) {
        self.update(Vec::clear);
    }

    pub fn get_dynamic_recipes_internal(&self) -> Vec<DynamicRecipe> {
        self.get_dynamic_recipes()
    }

    // The packet contains expanded item tags, so reloading tags invalidates it too.
    pub(crate) fn replacement_book(&self) -> Result<Bytes, WritingError> {
        let recipes = self.recipes.read().unwrap_or_else(PoisonError::into_inner);
        let mut book = recipes.book.lock().unwrap_or_else(PoisonError::into_inner);
        let tags = pumpkin_data::loaded_tags::load_count();
        if let Some((generation, data)) = &*book
            && *generation == tags
        {
            return Ok(data.clone());
        }
        let data = JavaClient::encode_packet(&CRecipeBookAdd::new(true, &recipes.dynamic))?;
        if pumpkin_data::loaded_tags::load_count() == tags {
            *book = Some((tags, data.clone()));
        }
        Ok(data)
    }
}

impl RecipeProvider for RecipeManager {
    fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe> {
        self.recipes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .dynamic
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::recipes::RecipeCategoryTypes;
    use pumpkin_protocol::codec::recipe::{
        OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult,
    };

    fn stone(count: u8) -> DynamicRecipe {
        DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
            recipe_id: Some("test:stone".to_owned()),
            category: RecipeCategoryTypes::Building,
            group: None,
            ingredients: vec![OwnedRecipeIngredient::Simple(
                "minecraft:cobblestone".to_owned(),
            )],
            result: OwnedRecipeResult {
                item_id: "minecraft:stone".to_owned(),
                count,
            },
        })
    }

    #[test]
    fn joining_players_share_one_book_until_recipes_or_tags_change() -> Result<(), WritingError> {
        let manager = RecipeManager::new();
        let compare = || -> Result<Bytes, WritingError> {
            let fresh = JavaClient::encode_packet(&CRecipeBookAdd::new(
                true,
                &manager.get_dynamic_recipes(),
            ))?;
            let packet = manager.replacement_book()?;
            assert_eq!(packet, fresh);
            assert!(std::ptr::eq(
                packet.as_ptr(),
                manager.replacement_book()?.as_ptr()
            ));
            Ok(packet)
        };
        let built_in = compare()?;
        manager.add_recipe(stone(1));
        let added = compare()?;
        assert_ne!(added, built_in);
        manager.add_recipes([stone(2)]);
        let extended = compare()?;
        assert_ne!(extended, added);
        manager.set_recipes(vec![stone(3)]);
        let replaced = compare()?;
        assert_ne!(replaced, added);
        {
            let recipes = manager
                .recipes
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            *recipes.book.lock().unwrap_or_else(PoisonError::into_inner) = Some((
                pumpkin_data::loaded_tags::load_count().wrapping_sub(1),
                Bytes::new(),
            ));
        };
        assert_eq!(replaced, compare()?);
        manager.clear();
        assert_eq!(built_in, compare()?);
        Ok(())
    }
}
