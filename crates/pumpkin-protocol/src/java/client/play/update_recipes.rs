use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};

use super::recipe_book_add::{
    resolve_item_tag, write_dynamic_ingredient_holderset, write_dynamic_result_slot_display,
    write_ingredient_holderset, write_result_slot_display,
};
use crate::{
    ClientPacket, ServerPacket, VarInt,
    codec::recipe::{DynamicRecipe, OwnedCookingRecipeType, OwnedRecipeIngredient},
    ser::{NetworkReadSliceExt, NetworkWriteExt, ReadingError, WritingError},
};
use pumpkin_data::{
    item::Item,
    packet::clientbound::play::UPDATE_RECIPES,
    potion_brewing::BREWING_RECIPES,
    recipes::{
        CookingRecipeType, RECIPES_COOKING, RECIPES_SMITHING_TRANSFORM, RECIPES_SMITHING_TRIM,
        RECIPES_STONECUTTING, RecipeIngredientTypes,
    },
};
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

/// Tells the client which items the crafting stations accept and what the stonecutter offers.
#[java_packet(UPDATE_RECIPES)]
pub struct CUpdateRecipes<'a> {
    pub raw_data: &'a [u8],
}

impl<'a> CUpdateRecipes<'a> {
    #[must_use]
    pub const fn new(raw_data: &'a [u8]) -> Self {
        Self { raw_data }
    }

    /// Encodes the vanilla recipes followed by `dynamic`. The stonecutter entries must keep
    /// the order of the server, because the client selects a recipe by its index.
    pub fn encode(
        dynamic: &[DynamicRecipe],
        version: JavaMinecraftVersion,
    ) -> Result<Vec<u8>, WritingError> {
        let mut data = Vec::new();
        ItemSets::collect(dynamic, version).write(&mut data)?;

        let dynamic_stonecutting = || {
            dynamic.iter().filter_map(|recipe| match recipe {
                DynamicRecipe::Stonecutting(recipe) => Some(recipe),
                _ => None,
            })
        };
        let count = RECIPES_STONECUTTING.len() + dynamic_stonecutting().count();
        data.write_var_int(&VarInt(count as i32))?;
        for recipe in RECIPES_STONECUTTING {
            write_ingredient_holderset(&mut data, &recipe.ingredient, version)?;
            write_result_slot_display(&mut data, &recipe.result, version)?;
        }
        for recipe in dynamic_stonecutting() {
            write_dynamic_ingredient_holderset(&mut data, &recipe.ingredient, version)?;
            write_dynamic_result_slot_display(&mut data, &recipe.result, version)?;
        }
        Ok(data)
    }
}

/// The items of each vanilla `RecipePropertySet`.
struct ItemSets {
    version: JavaMinecraftVersion,
    sets: BTreeMap<&'static str, BTreeSet<u16>>,
}

impl ItemSets {
    fn collect(dynamic: &[DynamicRecipe], version: JavaMinecraftVersion) -> Self {
        let mut sets = Self {
            version,
            sets: BTreeMap::new(),
        };
        sets.add_vanilla();
        for recipe in dynamic {
            sets.add_dynamic(recipe);
        }
        sets
    }

    fn add_vanilla(&mut self) {
        for recipe in RECIPES_COOKING {
            let (set, recipe) = match recipe {
                CookingRecipeType::Smelting(recipe) => ("furnace_input", recipe),
                CookingRecipeType::Blasting(recipe) => ("blast_furnace_input", recipe),
                CookingRecipeType::Smoking(recipe) => ("smoker_input", recipe),
                CookingRecipeType::CampfireCooking(recipe) => ("campfire_input", recipe),
            };
            self.add(set, &recipe.ingredient);
        }
        for recipe in RECIPES_SMITHING_TRANSFORM {
            self.add("smithing_template", &recipe.template);
            self.add("smithing_base", &recipe.base);
            self.add("smithing_addition", &recipe.addition);
        }
        for recipe in RECIPES_SMITHING_TRIM {
            self.add("smithing_template", &recipe.template);
            self.add("smithing_base", &recipe.base);
            self.add("smithing_addition", &recipe.addition);
        }
        for recipe in &BREWING_RECIPES {
            self.insert("brewing_input", recipe.from_item());
            self.insert("brewing_reagent", recipe.reagent());
        }
    }

    fn add_dynamic(&mut self, recipe: &DynamicRecipe) {
        match recipe {
            DynamicRecipe::Cooking(recipe) => {
                let (set, recipe) = match recipe {
                    OwnedCookingRecipeType::Smelting(recipe) => ("furnace_input", recipe),
                    OwnedCookingRecipeType::Blasting(recipe) => ("blast_furnace_input", recipe),
                    OwnedCookingRecipeType::Smoking(recipe) => ("smoker_input", recipe),
                    OwnedCookingRecipeType::CampfireCooking(recipe) => ("campfire_input", recipe),
                };
                self.add_owned(set, &recipe.ingredient);
            }
            DynamicRecipe::SmithingTransform(recipe) => {
                self.add_owned("smithing_template", &recipe.template);
                self.add_owned("smithing_base", &recipe.base);
                self.add_owned("smithing_addition", &recipe.addition);
            }
            DynamicRecipe::SmithingTrim(recipe) => {
                self.add_owned("smithing_template", &recipe.template);
                self.add_owned("smithing_base", &recipe.base);
                self.add_owned("smithing_addition", &recipe.addition);
            }
            DynamicRecipe::Brewing(recipe) => {
                self.add_named("brewing_input", &recipe.input_item);
                self.add_named("brewing_reagent", &recipe.reagent);
            }
            DynamicRecipe::Crafting(_)
            | DynamicRecipe::Stonecutting(_)
            | DynamicRecipe::SpecialCrafting(_) => {}
        }
    }

    fn add(&mut self, set: &'static str, ingredient: &RecipeIngredientTypes) {
        match ingredient {
            RecipeIngredientTypes::Simple(name) => self.add_named(set, name),
            RecipeIngredientTypes::Tagged(tag) => self.add_tag(set, tag),
            RecipeIngredientTypes::OneOf(names) => {
                for name in *names {
                    self.add_named(set, name);
                }
            }
        }
    }

    fn add_owned(&mut self, set: &'static str, ingredient: &OwnedRecipeIngredient) {
        match ingredient {
            OwnedRecipeIngredient::Simple(name) => self.add_named(set, name),
            OwnedRecipeIngredient::Tagged(tag) => self.add_tag(set, tag),
            OwnedRecipeIngredient::OneOf(names) => {
                for name in names {
                    self.add_named(set, name);
                }
            }
        }
    }

    fn add_tag(&mut self, set: &'static str, tag: &str) {
        for item in resolve_item_tag(tag, self.version).unwrap_or_default() {
            self.insert(set, item);
        }
    }

    fn add_named(&mut self, set: &'static str, name: &str) {
        if let Some(item) = Item::from_registry_key(name.strip_prefix("minecraft:").unwrap_or(name))
        {
            self.insert(set, item);
        }
    }

    fn insert(&mut self, set: &'static str, item: &Item) {
        self.sets.entry(set).or_default().insert(item.id);
    }

    fn write(&self, write: &mut impl Write) -> Result<(), WritingError> {
        write.write_var_int(&VarInt(self.sets.len() as i32))?;
        for (name, items) in &self.sets {
            write.write_string(&format!("minecraft:{name}"))?;
            write.write_var_int(&VarInt(items.len() as i32))?;
            for id in items {
                write.write_var_int(&VarInt(i32::from(*id)))?;
            }
        }
        Ok(())
    }
}

impl ClientPacket for CUpdateRecipes<'_> {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        write.write_slice(self.raw_data)?;
        Ok(())
    }
}

impl<'a> ServerPacket<'a> for CUpdateRecipes<'a> {
    fn read(bytebuf: &mut &'a [u8], _version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        let raw_data = bytebuf.read_remaining_slice_borrowed(usize::MAX)?;
        Ok(Self { raw_data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::recipe::{OwnedRecipeResult, OwnedStonecutterRecipe},
        ser::NetworkReadExt,
    };

    #[test]
    fn vanilla_and_datapack_recipes_decode_on_the_client() {
        let dynamic = [DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
            recipe_id: "test:dirt".into(),
            group: None,
            ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".into()),
            result: OwnedRecipeResult {
                item_id: "minecraft:diamond".into(),
                count: 3,
            },
        })];
        let data = CUpdateRecipes::encode(&dynamic, JavaMinecraftVersion::V_26_4).unwrap();
        let mut read = data.as_slice();

        let mut sets = BTreeMap::new();
        for _ in 0..read.get_var_int().unwrap().0 {
            let name = read.get_str().unwrap().to_string();
            let items: Vec<_> = (0..read.get_var_int().unwrap().0)
                .map(|_| read.get_var_int().unwrap().0)
                .collect();
            sets.insert(name, items);
        }
        assert_eq!(sets.len(), 9);
        for (set, item) in [
            ("minecraft:smithing_base", &Item::DIAMOND_SWORD),
            ("minecraft:smithing_addition", &Item::NETHERITE_INGOT),
            ("minecraft:furnace_input", &Item::RAW_IRON),
            ("minecraft:brewing_reagent", &Item::NETHER_WART),
        ] {
            assert!(sets[set].contains(&i32::from(item.id)), "{set}");
        }

        let count = read.get_var_int().unwrap().0 as usize;
        assert_eq!(count, RECIPES_STONECUTTING.len() + 1);
        let mut last = (0, 0, 0);
        for _ in 0..count {
            let ingredients = read.get_var_int().unwrap().0 - 1;
            assert!(ingredients > 0);
            let mut input = 0;
            for _ in 0..ingredients {
                input = read.get_var_int().unwrap().0;
            }
            // An item stack slot display with an unchanged stack.
            assert_eq!(read.get_var_int().unwrap().0, 5);
            let output = read.get_var_int().unwrap().0;
            let amount = read.get_var_int().unwrap().0;
            assert_eq!(read.get_var_int().unwrap().0, 0);
            assert_eq!(read.get_var_int().unwrap().0, 0);
            last = (input, output, amount);
        }
        assert_eq!(
            last,
            (i32::from(Item::DIRT.id), i32::from(Item::DIAMOND.id), 3)
        );
        assert!(read.is_empty());
    }
}
