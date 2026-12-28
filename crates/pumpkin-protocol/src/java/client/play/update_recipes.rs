use std::collections::BTreeSet;

use crate::{
    ClientPacket, ServerPacket, VarInt,
    codec::recipe::{DynamicRecipe, OwnedCookingRecipeType, OwnedRecipeIngredient},
    java::client::play::recipe_book_add::{
        resolve_item_tag, write_dynamic_ingredient_holderset, write_dynamic_result_slot_display,
        write_ingredient_holderset, write_result_slot_display,
    },
    ser::{NetworkReadSliceExt, NetworkWriteExt, ReadingError, WritingError},
};
use pumpkin_data::{
    item::Item,
    packet::clientbound::play::UPDATE_RECIPES,
    recipes::{
        CookingRecipeType, RECIPES_COOKING, RECIPES_SMITHING_TRANSFORM, RECIPES_SMITHING_TRIM,
        RECIPES_STONECUTTING, RecipeIngredientTypes,
    },
};
use pumpkin_macros::java_packet;
use pumpkin_util::version::JavaMinecraftVersion;

const PROPERTY_SET_SMITHING_BASE: &str = "minecraft:smithing_base";
const PROPERTY_SET_SMITHING_TEMPLATE: &str = "minecraft:smithing_template";
const PROPERTY_SET_SMITHING_ADDITION: &str = "minecraft:smithing_addition";
const PROPERTY_SET_FURNACE_INPUT: &str = "minecraft:furnace_input";
const PROPERTY_SET_BLAST_FURNACE_INPUT: &str = "minecraft:blast_furnace_input";
const PROPERTY_SET_SMOKER_INPUT: &str = "minecraft:smoker_input";
const PROPERTY_SET_CAMPFIRE_INPUT: &str = "minecraft:campfire_input";

#[java_packet(UPDATE_RECIPES)]
pub struct CUpdateRecipes<'a> {
    pub raw_data: &'a [u8],
}

impl<'a> CUpdateRecipes<'a> {
    #[must_use]
    pub const fn new(raw_data: &'a [u8]) -> Self {
        Self { raw_data }
    }

    /// Encodes the Java 1.21.2+ `ClientboundUpdateRecipesPacket` payload containing vanilla and
    /// dynamic recipe property sets (smithing & cooking inputs) and stonecutter recipes.
    pub fn encode_payload(
        dynamic_recipes: &[DynamicRecipe],
        version: JavaMinecraftVersion,
    ) -> Result<Vec<u8>, WritingError> {
        Self::encode_payload_filtered(dynamic_recipes, |_| false, version)
    }

    /// Encodes the Java 1.21.2+ `ClientboundUpdateRecipesPacket` payload, omitting vanilla
    /// recipes for which `is_vanilla_disabled(recipe_id)` returns `true`.
    #[expect(
        clippy::too_many_lines,
        reason = "encodes all 7 vanilla recipe property sets and stonecutter recipes in one pass"
    )]
    pub fn encode_payload_filtered(
        dynamic_recipes: &[DynamicRecipe],
        is_vanilla_disabled: impl Fn(&str) -> bool,
        version: JavaMinecraftVersion,
    ) -> Result<Vec<u8>, WritingError> {
        let mut smithing_base = BTreeSet::new();
        let mut smithing_template = BTreeSet::new();
        let mut smithing_addition = BTreeSet::new();
        let mut furnace_input = BTreeSet::new();
        let mut blast_furnace_input = BTreeSet::new();
        let mut smoker_input = BTreeSet::new();
        let mut campfire_input = BTreeSet::new();

        for recipe in RECIPES_SMITHING_TRANSFORM {
            if is_vanilla_disabled(recipe.recipe_id) {
                continue;
            }
            collect_static_ingredient(&recipe.template, version, &mut smithing_template);
            collect_static_ingredient(&recipe.base, version, &mut smithing_base);
            collect_static_ingredient(&recipe.addition, version, &mut smithing_addition);
        }
        for recipe in RECIPES_SMITHING_TRIM {
            if is_vanilla_disabled(recipe.recipe_id) {
                continue;
            }
            collect_static_ingredient(&recipe.template, version, &mut smithing_template);
            collect_static_ingredient(&recipe.base, version, &mut smithing_base);
            collect_static_ingredient(&recipe.addition, version, &mut smithing_addition);
        }
        for recipe in RECIPES_COOKING {
            if is_vanilla_disabled(recipe.recipe_id()) {
                continue;
            }
            match recipe {
                CookingRecipeType::Smelting(r) => {
                    collect_static_ingredient(&r.ingredient, version, &mut furnace_input);
                }
                CookingRecipeType::Blasting(r) => {
                    collect_static_ingredient(&r.ingredient, version, &mut blast_furnace_input);
                }
                CookingRecipeType::Smoking(r) => {
                    collect_static_ingredient(&r.ingredient, version, &mut smoker_input);
                }
                CookingRecipeType::CampfireCooking(r) => {
                    collect_static_ingredient(&r.ingredient, version, &mut campfire_input);
                }
            }
        }

        let mut dynamic_stonecutting = Vec::new();
        for recipe in dynamic_recipes {
            match recipe {
                DynamicRecipe::Stonecutting(r) => dynamic_stonecutting.push(r),
                DynamicRecipe::SmithingTransform(r) => {
                    collect_dynamic_ingredient(&r.template, version, &mut smithing_template);
                    collect_dynamic_ingredient(&r.base, version, &mut smithing_base);
                    collect_dynamic_ingredient(&r.addition, version, &mut smithing_addition);
                }
                DynamicRecipe::SmithingTrim(r) => {
                    collect_dynamic_ingredient(&r.template, version, &mut smithing_template);
                    collect_dynamic_ingredient(&r.base, version, &mut smithing_base);
                    collect_dynamic_ingredient(&r.addition, version, &mut smithing_addition);
                }
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(r)) => {
                    collect_dynamic_ingredient(&r.ingredient, version, &mut furnace_input);
                }
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Blasting(r)) => {
                    collect_dynamic_ingredient(&r.ingredient, version, &mut blast_furnace_input);
                }
                DynamicRecipe::Cooking(OwnedCookingRecipeType::Smoking(r)) => {
                    collect_dynamic_ingredient(&r.ingredient, version, &mut smoker_input);
                }
                DynamicRecipe::Cooking(OwnedCookingRecipeType::CampfireCooking(r)) => {
                    collect_dynamic_ingredient(&r.ingredient, version, &mut campfire_input);
                }
                DynamicRecipe::Crafting(_)
                | DynamicRecipe::Brewing(_)
                | DynamicRecipe::SpecialCrafting(_) => {}
            }
        }

        let property_sets: [(&str, &BTreeSet<u16>); 7] = [
            (PROPERTY_SET_SMITHING_BASE, &smithing_base),
            (PROPERTY_SET_SMITHING_TEMPLATE, &smithing_template),
            (PROPERTY_SET_SMITHING_ADDITION, &smithing_addition),
            (PROPERTY_SET_FURNACE_INPUT, &furnace_input),
            (PROPERTY_SET_BLAST_FURNACE_INPUT, &blast_furnace_input),
            (PROPERTY_SET_SMOKER_INPUT, &smoker_input),
            (PROPERTY_SET_CAMPFIRE_INPUT, &campfire_input),
        ];

        let mut buf = Vec::new();
        buf.write_var_int(&VarInt(property_sets.len() as i32))?;
        for (key, items) in property_sets {
            buf.write_string(key)?;
            buf.write_var_int(&VarInt(items.len() as i32))?;
            for &item_id in items {
                buf.write_var_int(&VarInt(i32::from(item_id)))?;
            }
        }

        let enabled_vanilla_stonecutting = RECIPES_STONECUTTING
            .iter()
            .filter(|recipe| !is_vanilla_disabled(recipe.recipe_id))
            .count();
        let total_stonecutting = enabled_vanilla_stonecutting + dynamic_stonecutting.len();
        buf.write_var_int(&VarInt(total_stonecutting as i32))?;
        for recipe in RECIPES_STONECUTTING {
            if is_vanilla_disabled(recipe.recipe_id) {
                continue;
            }
            write_ingredient_holderset(&mut buf, &recipe.ingredient, version)?;
            write_result_slot_display(&mut buf, &recipe.result, version)?;
        }
        for recipe in dynamic_stonecutting {
            write_dynamic_ingredient_holderset(&mut buf, &recipe.ingredient, version)?;
            write_dynamic_result_slot_display(&mut buf, &recipe.result, version)?;
        }

        Ok(buf)
    }
}

fn collect_static_ingredient(
    ingredient: &RecipeIngredientTypes,
    version: JavaMinecraftVersion,
    out: &mut BTreeSet<u16>,
) {
    match ingredient {
        RecipeIngredientTypes::Simple(id) => {
            let key = id.strip_prefix("minecraft:").unwrap_or(id);
            if let Some(item) = Item::from_registry_key(key) {
                out.insert(item.id);
            }
        }
        RecipeIngredientTypes::Tagged(tag) => {
            if let Some(items) = resolve_item_tag(tag, version) {
                for item in items {
                    out.insert(item.id);
                }
            }
        }
        RecipeIngredientTypes::OneOf(ids) => {
            for id in *ids {
                let key = id.strip_prefix("minecraft:").unwrap_or(id);
                if let Some(item) = Item::from_registry_key(key) {
                    out.insert(item.id);
                }
            }
        }
    }
}

fn collect_dynamic_ingredient(
    ingredient: &OwnedRecipeIngredient,
    version: JavaMinecraftVersion,
    out: &mut BTreeSet<u16>,
) {
    match ingredient {
        OwnedRecipeIngredient::Simple(id) | OwnedRecipeIngredient::CustomData { item: id, .. } => {
            let key = id.strip_prefix("minecraft:").unwrap_or(id);
            if let Some(item) = Item::from_registry_key(key) {
                out.insert(item.id);
            }
        }
        OwnedRecipeIngredient::Tagged(tag) => {
            if let Some(items) = resolve_item_tag(tag, version) {
                for item in items {
                    out.insert(item.id);
                }
            }
        }
        OwnedRecipeIngredient::OneOf(ids) => {
            for id in ids {
                let key = id.strip_prefix("minecraft:").unwrap_or(id);
                if let Some(item) = Item::from_registry_key(key) {
                    out.insert(item.id);
                }
            }
        }
        OwnedRecipeIngredient::Exact(stack) => {
            if !stack.is_empty() {
                out.insert(stack.item.id);
            }
        }
        OwnedRecipeIngredient::ExactOneOf(stacks) => {
            for stack in stacks {
                if !stack.is_empty() {
                    out.insert(stack.item.id);
                }
            }
        }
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
    use crate::codec::recipe::{
        OwnedRecipeResult, OwnedSmithingTransformRecipe, OwnedStonecutterRecipe,
    };
    use crate::ser::NetworkReadExt;

    #[test]
    fn encode_payload_includes_dynamic_stonecutting_and_smithing_property_sets() {
        let dynamic = vec![
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: "test:dirt_to_diamond".to_string(),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".to_string()),
                result: OwnedRecipeResult::from_id_count("minecraft:diamond".to_string(), 2),
                permission: None,
            }),
            DynamicRecipe::SmithingTransform(OwnedSmithingTransformRecipe {
                recipe_id: "test:stick_upgrade".to_string(),
                template: OwnedRecipeIngredient::Simple("minecraft:paper".to_string()),
                base: OwnedRecipeIngredient::Simple("minecraft:stick".to_string()),
                addition: OwnedRecipeIngredient::Simple("minecraft:emerald".to_string()),
                result: OwnedRecipeResult::from_id_count("minecraft:blaze_rod".to_string(), 1),
                permission: None,
            }),
        ];

        let payload = CUpdateRecipes::encode_payload(&dynamic, JavaMinecraftVersion::V_26_4)
            .expect("payload should encode");
        let mut cursor: &[u8] = &payload;

        // 7 vanilla property sets
        let set_count = cursor.get_var_int().expect("set count").0;
        assert_eq!(set_count, 7);

        let mut smithing_base_ids = Vec::new();
        for _ in 0..set_count {
            let key = cursor.get_str().expect("property set key");
            let count = cursor.get_var_int().expect("item count").0 as usize;
            let mut ids = Vec::with_capacity(count);
            for _ in 0..count {
                ids.push(cursor.get_var_int().expect("item id").0 as u16);
            }
            if key.as_ref() == PROPERTY_SET_SMITHING_BASE {
                smithing_base_ids = ids;
            }
        }
        assert!(
            smithing_base_ids.contains(&Item::STICK.id),
            "dynamic smithing base item should be present in smithing_base property set"
        );

        // Stonecutter recipe count includes static + 1 dynamic recipe
        let stonecutter_count = cursor.get_var_int().expect("stonecutter count").0 as usize;
        assert_eq!(stonecutter_count, RECIPES_STONECUTTING.len() + 1);
    }

    #[test]
    fn encode_payload_filtered_omits_disabled_vanilla_stonecutting() {
        let first_id = RECIPES_STONECUTTING[0].recipe_id;
        let payload = CUpdateRecipes::encode_payload_filtered(
            &[],
            |id| id == first_id,
            JavaMinecraftVersion::V_26_4,
        )
        .expect("filtered payload should encode");
        let mut cursor: &[u8] = &payload;
        let set_count = cursor.get_var_int().expect("set count").0;
        for _ in 0..set_count {
            let _key = cursor.get_str().expect("property set key");
            let count = cursor.get_var_int().expect("item count").0 as usize;
            for _ in 0..count {
                let _ = cursor.get_var_int().expect("item id");
            }
        }
        let stonecutter_count = cursor.get_var_int().expect("stonecutter count").0 as usize;
        assert_eq!(stonecutter_count, RECIPES_STONECUTTING.len() - 1);
    }
}
