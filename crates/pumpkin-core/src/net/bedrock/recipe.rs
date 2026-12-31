use pumpkin_data::item::{Item, JavaToBedrockItemMapping};
use pumpkin_protocol::{
    bedrock::{
        network_item::NetworkItemDescriptor,
        packets::client::crafting_data::CCraftingData,
        types::{
            ItemDescriptor, RecipeIngredient, RecipeIngredient_Legacy, RecipeUnlockRequirement,
            ShapedRecipePayload, ShapelessRecipePayload,
        },
    },
    codec::recipe::{
        DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe,
        OwnedRecipeIngredient, OwnedRecipeResult, OwnedStonecutterRecipe,
    },
};
use uuid::Uuid;

// Item tags present natively in Bedrock 1.26.60. Java-only tags are expanded into item descriptors.
const NATIVE_BEDROCK_TAGS: &[&str] = &[
    "minecraft:coals",
    "minecraft:crimson_stems",
    "minecraft:egg",
    "minecraft:logs",
    "minecraft:logs_that_burn",
    "minecraft:mangrove_logs",
    "minecraft:metal_nuggets",
    "minecraft:mushrooms_for_stew",
    "minecraft:planks",
    "minecraft:soul_fire_base_blocks",
    "minecraft:stone_crafting_materials",
    "minecraft:stone_tool_materials",
    "minecraft:trim_materials",
    "minecraft:trim_templates",
    "minecraft:trimmable_armors",
    "minecraft:warped_stems",
    "minecraft:wooden_slabs",
    "minecraft:wool",
];

/// Builds dynamic Bedrock recipe data registered at runtime via [`crate::server::RecipeManager`].
///
/// Vanilla Bedrock recipes are pre-encoded in [`pumpkin_data::bedrock_recipe`].
pub fn crafting_data(recipe_manager: &crate::server::RecipeManager) -> CCraftingData {
    let mut crafting_data = CCraftingData {
        shaped_recipes: Vec::new(),
        shapeless_recipes: Vec::new(),
        multi_recipes: Vec::new(),
        user_data_shapeless_recipes: Vec::new(),
        shapeless_chemistry_recipes: Vec::new(),
        smithing_transform_recipes: Vec::new(),
        smithing_trim_recipes: Vec::new(),
        potion_mixes: Vec::new(),
        container_mixes: Vec::new(),
        material_reducers: Vec::new(),
        clear_recipes: false,
    };

    let dynamic = recipe_manager.get_dynamic_recipes_internal();
    if dynamic.is_empty() {
        return crafting_data;
    }

    let mut network_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
    for recipe in dynamic {
        match recipe {
            DynamicRecipe::Crafting(crafting) => {
                append_dynamic_crafting_recipe(&mut crafting_data, &crafting, &mut network_id);
            }
            DynamicRecipe::Stonecutting(stonecutting) => {
                append_dynamic_stonecutter_recipe(
                    &mut crafting_data,
                    &stonecutting,
                    &mut network_id,
                );
            }
            DynamicRecipe::Cooking(cooking) => {
                append_dynamic_cooking_recipe(&mut crafting_data, &cooking, &mut network_id);
            }
            DynamicRecipe::Brewing(_)
            | DynamicRecipe::SmithingTransform(_)
            | DynamicRecipe::SmithingTrim(_)
            | DynamicRecipe::SpecialCrafting(_) => {}
        }
    }

    crafting_data
}

/// Resolves a Bedrock stonecutter `recipe_network_id` to `(bedrock_item_id, bedrock_aux_value)`.
pub fn stonecutter_output_for_recipe_id(
    recipe_manager: Option<&crate::server::RecipeManager>,
    recipe_id: u32,
) -> Option<(i16, u32)> {
    let static_recipes = pumpkin_data::bedrock_recipe::STONECUTTER_RECIPES;
    if let Ok(index) = static_recipes.binary_search_by_key(&recipe_id, |entry| entry.network_id) {
        let entry = &static_recipes[index];
        return Some((entry.output_item_id, entry.output_aux_value));
    }

    if recipe_id >= pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID
        && let Some(manager) = recipe_manager
    {
        let data = crafting_data(manager);
        for shapeless in data.shapeless_recipes {
            if shapeless.block == "stonecutter"
                && shapeless.recipe_network_id == recipe_id
                && let Some(out) = shapeless.output.first()
                && let Ok(item_id) = i16::try_from(out.id)
            {
                return Some((item_id, out.aux_value));
            }
        }
    }

    None
}

fn into_legacy_inputs(variant: &[RecipeIngredient]) -> Vec<RecipeIngredient_Legacy> {
    variant
        .iter()
        .cloned()
        .map(RecipeIngredient_Legacy::from)
        .collect()
}

fn item_descriptor(identifier: &str) -> Option<RecipeIngredient> {
    let item = Item::from_registry_key(identifier)?;
    let mapping = JavaToBedrockItemMapping::from_java_item_id(item.id)?;
    Some(RecipeIngredient {
        descriptor: ItemDescriptor::ItemName {
            full_name: mapping.bedrock_item.registry_key.to_string(),
            aux_value: mapping.bedrock_data.cast_signed(),
        },
        stack_size: 1,
    })
}

fn empty_ingredient() -> RecipeIngredient {
    RecipeIngredient {
        descriptor: ItemDescriptor::Empty,
        stack_size: 0,
    }
}

fn tag_ingredient(tag: String) -> RecipeIngredient {
    RecipeIngredient {
        descriptor: ItemDescriptor::ItemTag { item_tag: tag },
        stack_size: 1,
    }
}

fn push_unique(
    mut options: Vec<RecipeIngredient>,
    option: RecipeIngredient,
) -> Vec<RecipeIngredient> {
    if !options.contains(&option) {
        options.push(option);
    }
    options
}

/// Expands the per-slot option lists of a recipe into the variants Bedrock
/// needs, one entry per variant holding the chosen descriptor of every slot.
///
/// Slots sharing an identical option list must resolve to the same choice (the
/// two planks of a stick recipe, for example), so identical lists collapse into
/// a single dimension. Slots with different lists are independent, so every
/// combination of their choices is a valid variant.
fn ingredient_variants(options: &[Vec<RecipeIngredient>]) -> Vec<Vec<RecipeIngredient>> {
    if options.iter().any(Vec::is_empty) {
        return Vec::new();
    }

    let mut dimensions: Vec<(&[RecipeIngredient], Vec<usize>)> = Vec::new();
    for (slot, list) in options.iter().enumerate() {
        let list = list.as_slice();
        match dimensions.iter_mut().find(|(options, _)| *options == list) {
            Some((_, slots)) => slots.push(slot),
            None => dimensions.push((list, vec![slot])),
        }
    }

    let mut variants = vec![vec![empty_ingredient(); options.len()]];
    for (list, slots) in &dimensions {
        let mut combined = Vec::with_capacity(variants.len() * list.len());
        for variant in &variants {
            for choice in *list {
                let mut variant = variant.clone();
                for &slot in slots {
                    variant[slot] = choice.clone();
                }
                combined.push(variant);
            }
        }
        variants = combined;
    }

    variants
}

fn owned_ingredient_options(ingredient: &OwnedRecipeIngredient) -> Vec<RecipeIngredient> {
    match ingredient {
        OwnedRecipeIngredient::Simple(identifier) => {
            item_descriptor(identifier).into_iter().collect()
        }
        OwnedRecipeIngredient::Tagged(tag) => {
            let tag = tag.strip_prefix('#').unwrap_or(tag);
            if NATIVE_BEDROCK_TAGS.contains(&tag) {
                return vec![tag_ingredient(tag.to_string())];
            }

            pumpkin_data::tag::get_tag_ids(pumpkin_data::tag::RegistryKey::Item, tag)
                .into_iter()
                .flatten()
                .filter_map(|&id| Item::from_id(id))
                .filter_map(|item| item_descriptor(item.registry_key))
                .fold(Vec::new(), push_unique)
        }
        OwnedRecipeIngredient::OneOf(identifiers) => identifiers
            .iter()
            .filter_map(|identifier| item_descriptor(identifier))
            .fold(Vec::new(), push_unique),
    }
}

fn owned_output_descriptor(result: &OwnedRecipeResult) -> Option<NetworkItemDescriptor> {
    let item = Item::from_registry_key(&result.item_id)?;
    let mapping = JavaToBedrockItemMapping::from_java_item_id(item.id)?;
    Some(NetworkItemDescriptor {
        id: i32::from(mapping.bedrock_item.id),
        stack_size: u16::from(result.count),
        aux_value: mapping.bedrock_data,
        block_runtime_id: i32::from(mapping.bedrock_block_state),
        nbt_data: pumpkin_nbt::Nbt::default(),
        place_on_blocks: Vec::new(),
        destroy_blocks: Vec::new(),
        shield_blocking_tick: 0,
    })
}

fn append_dynamic_crafting_recipe(
    crafting_data: &mut CCraftingData,
    recipe: &OwnedCraftingRecipe,
    network_id: &mut u32,
) {
    match recipe {
        OwnedCraftingRecipe::Shaped {
            recipe_id,
            key,
            pattern,
            result,
            ..
        } => {
            let Ok(height) = i32::try_from(pattern.len()) else {
                return;
            };
            let Ok(width) = i32::try_from(pattern.iter().map(String::len).max().unwrap_or(0))
            else {
                return;
            };
            let Ok(width_usize) = usize::try_from(width) else {
                return;
            };
            let mut options = Vec::new();
            for row in pattern {
                for column in 0..width_usize {
                    let symbol = row.chars().nth(column).unwrap_or(' ');
                    options.push(if symbol == ' ' {
                        vec![empty_ingredient()]
                    } else {
                        key.iter()
                            .find(|(k, _)| *k == symbol)
                            .map_or_else(Vec::new, |(_, ingredient)| {
                                owned_ingredient_options(ingredient)
                            })
                    });
                }
            }

            let Some(output) = owned_output_descriptor(result) else {
                return;
            };
            for variant in ingredient_variants(&options) {
                let id_str = recipe_id
                    .clone()
                    .unwrap_or_else(|| format!("pumpkin:dynamic_{network_id}"));
                crafting_data.shaped_recipes.push(ShapedRecipePayload {
                    recipe_id: id_str,
                    width,
                    height,
                    input: into_legacy_inputs(&variant),
                    output: vec![output.clone()],
                    uuid: Uuid::from_u128(u128::from(*network_id)),
                    block: "crafting_table".to_string(),
                    priority: 1,
                    assume_symmetry: true,
                    unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
                    recipe_network_id: *network_id,
                });
                *network_id += 1;
            }
        }
        OwnedCraftingRecipe::Shapeless {
            recipe_id,
            ingredients,
            result,
            ..
        } => {
            let options = ingredients
                .iter()
                .map(owned_ingredient_options)
                .collect::<Vec<_>>();
            let Some(output) = owned_output_descriptor(result) else {
                return;
            };
            for variant in ingredient_variants(&options) {
                let id_str = recipe_id
                    .clone()
                    .unwrap_or_else(|| format!("pumpkin:dynamic_{network_id}"));
                crafting_data
                    .shapeless_recipes
                    .push(ShapelessRecipePayload {
                        recipe_id: id_str,
                        input: into_legacy_inputs(&variant),
                        output: vec![output.clone()],
                        uuid: Uuid::from_u128(u128::from(*network_id)),
                        block: "crafting_table".to_string(),
                        priority: 1,
                        unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
                        recipe_network_id: *network_id,
                    });
                *network_id += 1;
            }
        }
    }
}

fn append_dynamic_stonecutter_recipe(
    crafting_data: &mut CCraftingData,
    recipe: &OwnedStonecutterRecipe,
    network_id: &mut u32,
) {
    let options = owned_ingredient_options(&recipe.ingredient);
    let Some(output) = owned_output_descriptor(&recipe.result) else {
        return;
    };
    for variant in ingredient_variants(&[options]) {
        crafting_data
            .shapeless_recipes
            .push(ShapelessRecipePayload {
                recipe_id: recipe.recipe_id.clone(),
                input: into_legacy_inputs(&variant),
                output: vec![output.clone()],
                uuid: Uuid::from_u128(u128::from(*network_id)),
                block: "stonecutter".to_string(),
                priority: 1,
                unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
                recipe_network_id: *network_id,
            });
        *network_id += 1;
    }
}

fn append_dynamic_cooking_recipe(
    crafting_data: &mut CCraftingData,
    recipe: &OwnedCookingRecipeType,
    network_id: &mut u32,
) {
    let (inner, blocks): (&OwnedCookingRecipe, &[&str]) = match recipe {
        OwnedCookingRecipeType::Blasting(inner) => (inner, &["blast_furnace"]),
        OwnedCookingRecipeType::Smelting(inner) => (inner, &["furnace"]),
        OwnedCookingRecipeType::Smoking(inner) => (inner, &["smoker"]),
        OwnedCookingRecipeType::CampfireCooking(inner) => (inner, &["campfire", "soul_campfire"]),
    };
    let options = owned_ingredient_options(&inner.ingredient);
    let Some(output) = owned_output_descriptor(&inner.result) else {
        return;
    };
    let variants = ingredient_variants(&[options]);
    for &block in blocks {
        for variant in &variants {
            crafting_data
                .shapeless_recipes
                .push(ShapelessRecipePayload {
                    recipe_id: inner.recipe_id.clone(),
                    input: into_legacy_inputs(variant),
                    output: vec![output.clone()],
                    uuid: Uuid::from_u128(u128::from(*network_id)),
                    block: block.to_string(),
                    priority: 0,
                    unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
                    recipe_network_id: *network_id,
                });
            *network_id += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_protocol::{
        bedrock::types::{ItemDescriptor, RecipeIngredient},
        codec::recipe::OwnedRecipeIngredient,
    };

    use super::{ingredient_variants, owned_ingredient_options, stonecutter_output_for_recipe_id};

    fn item(identifier: &str) -> RecipeIngredient {
        RecipeIngredient {
            descriptor: ItemDescriptor::ItemName {
                full_name: identifier.to_string(),
                aux_value: 0,
            },
            stack_size: 1,
        }
    }

    #[test]
    fn native_planks_tag_is_preserved() {
        let options =
            owned_ingredient_options(&OwnedRecipeIngredient::Tagged("#minecraft:planks".into()));

        assert_eq!(options.len(), 1);
        assert_eq!(
            options.first(),
            Some(&RecipeIngredient {
                descriptor: ItemDescriptor::ItemTag {
                    item_tag: "minecraft:planks".to_string(),
                },
                stack_size: 1,
            })
        );
    }

    #[test]
    fn java_only_log_tag_is_expanded() {
        let options =
            owned_ingredient_options(&OwnedRecipeIngredient::Tagged("#minecraft:oak_logs".into()));

        assert!(options.contains(&item("minecraft:oak_log")));
        assert!(options.contains(&item("minecraft:stripped_oak_log")));
        assert!(options.contains(&item("minecraft:oak_wood")));
        assert!(options.contains(&item("minecraft:stripped_oak_wood")));
    }

    #[test]
    fn repeated_wood_type_stays_aligned_across_variants() {
        let options =
            owned_ingredient_options(&OwnedRecipeIngredient::Tagged("#minecraft:oak_logs".into()));
        let variants = ingredient_variants(&[options.clone(), options]);

        assert!(variants.len() > 1);
        assert!(
            variants
                .iter()
                .all(|variant| variant.first() == variant.get(1))
        );
    }

    #[test]
    fn distinct_ingredients_produce_every_combination() {
        let logs = vec![
            item("minecraft:oak_log"),
            item("minecraft:birch_log"),
            item("minecraft:spruce_log"),
        ];
        let planks = vec![item("minecraft:oak_planks"), item("minecraft:birch_planks")];

        let variants = ingredient_variants(&[logs, planks]);

        assert_eq!(variants.len(), 6);
        for log in [
            "minecraft:oak_log",
            "minecraft:birch_log",
            "minecraft:spruce_log",
        ] {
            for planks in ["minecraft:oak_planks", "minecraft:birch_planks"] {
                assert!(
                    variants
                        .iter()
                        .any(|variant| variant.as_slice() == [item(log), item(planks)]),
                    "missing combination of {log} with {planks}"
                );
            }
        }
    }

    #[test]
    fn static_stonecutter_recipe_id_resolves_to_bedrock_output() {
        let first = &pumpkin_data::bedrock_recipe::STONECUTTER_RECIPES[0];
        let resolved = stonecutter_output_for_recipe_id(None, first.network_id);
        assert_eq!(
            resolved,
            Some((first.output_item_id, first.output_aux_value))
        );
        assert_eq!(stonecutter_output_for_recipe_id(None, 0), None);
    }
}
