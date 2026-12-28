use pumpkin_data::bedrock_recipe::{STONECUTTER_RECIPES, StonecutterRecipe};
use pumpkin_data::item::{Item, JavaToBedrockItemMapping};
use pumpkin_data::loaded_tags;
use pumpkin_data::tag::RegistryKey;
use pumpkin_inventory::stonecutter_screen_handler::StonecutterRecipeChoice;
use pumpkin_protocol::{
    bedrock::{
        client::{
            BedrockRecipe, BedrockShapedRecipe, BedrockShapelessRecipe, ItemDescriptorCount,
            RecipeUnlockRequirement,
        },
        network_item::NetworkItemDescriptor,
    },
    codec::{
        recipe::{
            DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe,
            OwnedRecipeIngredient, OwnedRecipeResult, OwnedStonecutterRecipe,
        },
        var_int::VarInt,
        var_uint::VarUInt,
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

/// The most variants one recipe is expanded into: the count multiplies with every ingredient
/// tag, whose size data packs choose.
const MAX_INGREDIENT_VARIANTS: usize = 4096;

/// Builds dynamic Bedrock recipe entries registered at runtime via [`crate::server::RecipeManager`].
///
/// Vanilla Bedrock recipes are pre-encoded in [`pumpkin_data::bedrock_recipe`].
// TODO: those keep Bedrock's own tags when a data pack changes them, so its clients miss added
// items and are refused removed ones. The protocol has no documented packet for tag contents.
pub fn crafting_data(recipe_manager: &crate::server::RecipeManager) -> Vec<BedrockRecipe> {
    let dynamic = recipe_manager.get_dynamic_recipes_internal();
    if dynamic.is_empty() {
        return Vec::new();
    }

    let mut recipes = Vec::new();
    let mut network_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
    for recipe in dynamic.iter() {
        match recipe {
            DynamicRecipe::Crafting(crafting) => {
                append_dynamic_crafting_recipe(&mut recipes, crafting, &mut network_id);
            }
            DynamicRecipe::Stonecutting(stonecutting) => {
                append_dynamic_stonecutter_recipe(&mut recipes, stonecutting, &mut network_id);
            }
            DynamicRecipe::Cooking(cooking) => {
                append_dynamic_cooking_recipe(&mut recipes, cooking, &mut network_id);
            }
            DynamicRecipe::Brewing(_)
            | DynamicRecipe::SmithingTransform(_)
            | DynamicRecipe::SmithingTrim(_)
            | DynamicRecipe::SpecialCrafting(_) => {}
        }
    }
    recipes
}

/// The stonecutter recipes among `recipes`, for [`stonecutter_choice`].
pub fn stonecutter_recipes(recipes: &[BedrockRecipe]) -> Box<[StonecutterRecipe]> {
    recipes
        .iter()
        .filter_map(|recipe| match recipe {
            BedrockRecipe::Shapeless(recipe) if recipe.block == "stonecutter" => {
                let output = recipe.output.first()?;
                Some(StonecutterRecipe {
                    network_id: recipe.recipe_network_id.0,
                    output_item_id: i16::try_from(output.id.0).ok()?,
                    output_aux_value: output.aux_value.0,
                    output_count: output.stack_size,
                })
            }
            _ => None,
        })
        .collect()
}

/// The index in `available` of the choice a Bedrock client made by its `recipe_network_id`,
/// or none when `available` lacks that exact result.
pub fn stonecutter_choice(
    sent: &[StonecutterRecipe],
    recipe_id: u32,
    available: &[StonecutterRecipeChoice],
) -> Option<usize> {
    let recipe = stonecutter_recipe(sent, recipe_id)?;
    available.iter().position(|choice| {
        let name = choice.result_id.strip_prefix("minecraft:");
        // Choices can differ in their count alone.
        u16::from(choice.count) == recipe.output_count
            && Item::from_registry_key(name.unwrap_or(&choice.result_id))
                .and_then(|item| JavaToBedrockItemMapping::from_java_item_id(item.id))
                .is_some_and(|mapping| {
                    mapping.bedrock_item.id == recipe.output_item_id
                        && mapping.bedrock_data == recipe.output_aux_value
                })
    })
}

/// Resolves a Bedrock stonecutter `recipe_network_id`.
/// `sent` are the dynamic recipes the client got: a reload numbers them anew.
// TODO: send the recipes again on a reload; until then Bedrock clients keep those from joining.
fn stonecutter_recipe(sent: &[StonecutterRecipe], recipe_id: u32) -> Option<StonecutterRecipe> {
    [&STONECUTTER_RECIPES[..], sent]
        .into_iter()
        .find_map(|recipes| {
            let index = recipes
                .binary_search_by_key(&recipe_id, |recipe| recipe.network_id)
                .ok()?;
            recipes.get(index)
        })
        .copied()
}

fn item_descriptor(identifier: &str) -> Option<ItemDescriptorCount> {
    let item = Item::from_registry_key(identifier)?;
    let mapping = JavaToBedrockItemMapping::from_java_item_id(item.id)?;
    Some(ItemDescriptorCount::item(
        mapping.bedrock_item.registry_key.to_string(),
        mapping.bedrock_data.cast_signed(),
    ))
}

fn push_unique(
    mut options: Vec<ItemDescriptorCount>,
    option: ItemDescriptorCount,
) -> Vec<ItemDescriptorCount> {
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
/// combination of their choices is a valid variant, up to [`MAX_INGREDIENT_VARIANTS`].
// TODO: Java also matches mixed choices for identical lists; Bedrock clients do not get those.
fn ingredient_variants(options: &[Vec<ItemDescriptorCount>]) -> Vec<Vec<ItemDescriptorCount>> {
    if options.iter().any(Vec::is_empty) {
        return Vec::new();
    }

    let mut dimensions: Vec<(&[ItemDescriptorCount], Vec<usize>)> = Vec::new();
    for (slot, list) in options.iter().enumerate() {
        let list = list.as_slice();
        match dimensions.iter_mut().find(|(options, _)| *options == list) {
            Some((_, slots)) => slots.push(slot),
            None => dimensions.push((list, vec![slot])),
        }
    }

    let mut variants = vec![vec![ItemDescriptorCount::empty(); options.len()]];
    for (list, slots) in &dimensions {
        // Pairs the longer of the two evenly with the other, so the limit drops no choice.
        let (long, short) = (
            variants.len().max(list.len()),
            variants.len().min(list.len()),
        );
        let count = (long * short).min(MAX_INGREDIENT_VARIANTS);
        let combined = (0..count)
            .map(|i| {
                let (long_index, short_index) = (i % long, (i / long + i % long) % short);
                let (variant, choice) = if variants.len() == long {
                    (long_index, short_index)
                } else {
                    (short_index, long_index)
                };
                let mut variant = variants[variant].clone();
                for &slot in slots {
                    variant[slot] = list[choice].clone();
                }
                variant
            })
            .collect();
        variants = combined;
    }

    variants
}

fn owned_ingredient_options(ingredient: &OwnedRecipeIngredient) -> Vec<ItemDescriptorCount> {
    match ingredient {
        OwnedRecipeIngredient::Simple(identifier)
        | OwnedRecipeIngredient::CustomData {
            item: identifier, ..
        } => item_descriptor(identifier).into_iter().collect(),
        OwnedRecipeIngredient::Tagged(tag) => {
            let tag = tag.strip_prefix('#').unwrap_or(tag);
            // Bedrock's own tags do not follow a data pack.
            if NATIVE_BEDROCK_TAGS.contains(&tag)
                && !loaded_tags::is_changed(RegistryKey::Item, tag)
            {
                return vec![ItemDescriptorCount::tag(tag.to_string())];
            }

            loaded_tags::ids(RegistryKey::Item, tag)
                .unwrap_or_default()
                .iter()
                .filter_map(|&id| Item::from_id(id))
                .filter_map(|item| item_descriptor(item.registry_key))
                .fold(Vec::new(), push_unique)
        }
        OwnedRecipeIngredient::OneOf(identifiers) => identifiers
            .iter()
            .filter_map(|identifier| item_descriptor(identifier))
            .fold(Vec::new(), push_unique),
        OwnedRecipeIngredient::Exact(stack) => (!stack.is_empty())
            .then(|| item_descriptor(stack.item.registry_key))
            .flatten()
            .into_iter()
            .collect(),
        OwnedRecipeIngredient::ExactOneOf(stacks) => stacks
            .iter()
            .filter(|stack| !stack.is_empty())
            .filter_map(|stack| item_descriptor(stack.item.registry_key))
            .fold(Vec::new(), push_unique),
    }
}

fn owned_output_descriptor(result: &OwnedRecipeResult) -> Option<NetworkItemDescriptor> {
    let item = Item::from_registry_key(&result.item_id)?;
    let mapping = JavaToBedrockItemMapping::from_java_item_id(item.id)?;
    Some(NetworkItemDescriptor {
        id: VarInt::from(mapping.bedrock_item.id),
        stack_size: u16::from(result.count),
        aux_value: VarUInt(mapping.bedrock_data),
        block_runtime_id: VarInt::from(mapping.bedrock_block_state),
        nbt_data: pumpkin_nbt::Nbt::default(),
        place_on_blocks: Vec::new(),
        destroy_blocks: Vec::new(),
        shield_blocking_tick: 0,
    })
}

fn append_dynamic_crafting_recipe(
    recipes: &mut Vec<BedrockRecipe>,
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
                        vec![ItemDescriptorCount::empty()]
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
            for input in ingredient_variants(&options) {
                let id_str = recipe_id
                    .clone()
                    .unwrap_or_else(|| format!("pumpkin:dynamic_{network_id}"));
                recipes.push(BedrockRecipe::Shaped(BedrockShapedRecipe {
                    recipe_id: id_str,
                    width: VarInt(width),
                    height: VarInt(height),
                    input,
                    output: vec![output.clone()],
                    uuid: Uuid::from_u128(u128::from(*network_id)),
                    block: "crafting_table".to_string(),
                    priority: VarInt(1),
                    assume_symmetry: true,
                    unlock_requirement: RecipeUnlockRequirement { context: 1 },
                    recipe_network_id: VarUInt(*network_id),
                }));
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
            append_dynamic_shapeless_entries(
                recipes,
                recipe_id.as_deref(),
                &options,
                result,
                network_id,
            );
        }
        OwnedCraftingRecipe::Transmute {
            recipe_id,
            input,
            material,
            result,
            ..
        } => {
            let options = vec![
                owned_ingredient_options(input),
                owned_ingredient_options(material),
            ];
            append_dynamic_shapeless_entries(
                recipes,
                recipe_id.as_deref(),
                &options,
                result,
                network_id,
            );
        }
    }
}

fn append_dynamic_shapeless_entries(
    recipes: &mut Vec<BedrockRecipe>,
    recipe_id: Option<&str>,
    options: &[Vec<ItemDescriptorCount>],
    result: &OwnedRecipeResult,
    network_id: &mut u32,
) {
    let Some(output) = owned_output_descriptor(result) else {
        return;
    };
    for input in ingredient_variants(options) {
        let id_str = recipe_id.map_or_else(
            || format!("pumpkin:dynamic_{network_id}"),
            ToString::to_string,
        );
        recipes.push(BedrockRecipe::Shapeless(BedrockShapelessRecipe {
            recipe_id: id_str,
            input,
            output: vec![output.clone()],
            uuid: Uuid::from_u128(u128::from(*network_id)),
            block: "crafting_table".to_string(),
            priority: VarInt(1),
            unlock_requirement: RecipeUnlockRequirement { context: 1 },
            recipe_network_id: VarUInt(*network_id),
        }));
        *network_id += 1;
    }
}

fn append_dynamic_stonecutter_recipe(
    recipes: &mut Vec<BedrockRecipe>,
    recipe: &OwnedStonecutterRecipe,
    network_id: &mut u32,
) {
    let options = owned_ingredient_options(&recipe.ingredient);
    let Some(output) = owned_output_descriptor(&recipe.result) else {
        return;
    };
    for input in ingredient_variants(&[options]) {
        recipes.push(BedrockRecipe::Shapeless(BedrockShapelessRecipe {
            recipe_id: recipe.recipe_id.clone(),
            input,
            output: vec![output.clone()],
            uuid: Uuid::from_u128(u128::from(*network_id)),
            block: "stonecutter".to_string(),
            priority: VarInt(1),
            unlock_requirement: RecipeUnlockRequirement { context: 1 },
            recipe_network_id: VarUInt(*network_id),
        }));
        *network_id += 1;
    }
}

fn append_dynamic_cooking_recipe(
    recipes: &mut Vec<BedrockRecipe>,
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
        for input in &variants {
            recipes.push(BedrockRecipe::Shapeless(BedrockShapelessRecipe {
                recipe_id: inner.recipe_id.clone(),
                input: input.clone(),
                output: vec![output.clone()],
                uuid: Uuid::from_u128(u128::from(*network_id)),
                block: block.to_string(),
                priority: VarInt(0),
                unlock_requirement: RecipeUnlockRequirement { context: 1 },
                recipe_network_id: VarUInt(*network_id),
            }));
            *network_id += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use pumpkin_protocol::{
        bedrock::client::{ItemDescriptorCount, RecipeItemDescriptor},
        codec::recipe::{
            DynamicRecipe, OwnedRecipeIngredient, OwnedRecipeResult, OwnedStonecutterRecipe,
        },
    };

    use super::{
        MAX_INGREDIENT_VARIANTS, STONECUTTER_RECIPES, StonecutterRecipeChoice, crafting_data,
        ingredient_variants, owned_ingredient_options, stonecutter_choice, stonecutter_recipe,
        stonecutter_recipes,
    };
    use crate::server::RecipeManager;

    fn item(identifier: &str) -> ItemDescriptorCount {
        ItemDescriptorCount::item(identifier.to_string(), 0)
    }

    fn identifiers(variant: &[ItemDescriptorCount]) -> Vec<&str> {
        variant
            .iter()
            .map(|option| match &option.descriptor {
                RecipeItemDescriptor::Item { identifier, .. } => identifier.as_str(),
                other => panic!("expected an item descriptor, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn native_planks_tag_is_preserved() {
        let options =
            owned_ingredient_options(&OwnedRecipeIngredient::Tagged("#minecraft:planks".into()));

        assert_eq!(options.len(), 1);
        assert!(matches!(
            options.first().map(|option| &option.descriptor),
            Some(RecipeItemDescriptor::Tag(tag)) if tag == "minecraft:planks"
        ));
    }

    #[test]
    fn java_only_log_tag_is_expanded() {
        let options =
            owned_ingredient_options(&OwnedRecipeIngredient::Tagged("#minecraft:oak_logs".into()));
        let identifiers = options
            .iter()
            .filter_map(|option| match &option.descriptor {
                RecipeItemDescriptor::Item { identifier, .. } => Some(identifier.as_str()),
                RecipeItemDescriptor::Empty | RecipeItemDescriptor::Tag(_) => None,
            })
            .collect::<Vec<_>>();

        assert!(identifiers.contains(&"minecraft:oak_log"));
        assert!(identifiers.contains(&"minecraft:stripped_oak_log"));
        assert!(identifiers.contains(&"minecraft:oak_wood"));
        assert!(identifiers.contains(&"minecraft:stripped_oak_wood"));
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

        let combinations = variants
            .iter()
            .map(|variant| identifiers(variant))
            .collect::<Vec<_>>();
        assert_eq!(combinations.len(), 6);
        for log in [
            "minecraft:oak_log",
            "minecraft:birch_log",
            "minecraft:spruce_log",
        ] {
            for planks in ["minecraft:oak_planks", "minecraft:birch_planks"] {
                assert!(
                    combinations.contains(&vec![log, planks]),
                    "missing combination of {log} with {planks}"
                );
            }
        }
    }

    #[test]
    fn large_ingredient_lists_stop_at_the_variant_limit() {
        let list = |name: &str| (0..50).map(|i| item(&format!("{name}{i}"))).collect();

        let variants = ingredient_variants(&[list("a"), list("b"), list("c")]);

        assert_eq!(variants.len(), MAX_INGREDIENT_VARIANTS);
        let distinct: HashSet<_> = variants
            .iter()
            .map(|variant| identifiers(variant))
            .collect();
        assert_eq!(distinct.len(), MAX_INGREDIENT_VARIANTS);
        for slot in 0..3 {
            let choices: HashSet<_> = distinct.iter().map(|variant| variant[slot]).collect();
            assert_eq!(choices.len(), 50);
        }
    }

    #[test]
    fn a_sent_stonecutter_recipe_keeps_its_output() {
        let recipe = |ingredient: &str, output: &str| {
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: format!("test:{output}"),
                group: None,
                ingredient: OwnedRecipeIngredient::OneOf(
                    ingredient.split(' ').map(Into::into).collect(),
                ),
                result: OwnedRecipeResult {
                    item_id: output.to_owned(),
                    count: 1,
                },
            })
        };
        let recipes = |first: &str| {
            let manager = RecipeManager::new();
            manager.set_recipes(vec![recipe(first, "stone"), recipe("dirt", "bricks")]);
            stonecutter_recipes(&crafting_data(&manager))
        };

        let sent = recipes("sand gravel");
        let reloaded = recipes("sand");
        let (Some(bricks), Some(renumbered)) = (sent.last(), reloaded.last()) else {
            panic!("both loads have a bricks recipe");
        };

        assert_ne!(bricks.network_id, renumbered.network_id);
        assert_eq!(stonecutter_recipe(&sent, bricks.network_id), Some(*bricks));
    }

    #[test]
    fn stonecutter_choices_with_the_same_item_differ_by_count() {
        let recipe = |count| {
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: format!("test:bricks_{count}"),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".into()),
                result: OwnedRecipeResult {
                    item_id: "minecraft:bricks".to_owned(),
                    count,
                },
            })
        };
        let manager = RecipeManager::new();
        manager.set_recipes(vec![recipe(1), recipe(4)]);
        let sent = stonecutter_recipes(&crafting_data(&manager));
        let available = [1, 4].map(|count| StonecutterRecipeChoice {
            result_id: "minecraft:bricks".to_owned(),
            count,
            components: &[],
        });

        let chosen: Vec<_> = sent
            .iter()
            .map(|recipe| stonecutter_choice(&sent, recipe.network_id, &available))
            .collect();
        assert_eq!(chosen, [Some(0), Some(1)]);

        // A choice that is gone is refused, not replaced by the other count.
        let remaining = &available[1..];
        let chosen: Vec<_> = sent
            .iter()
            .map(|recipe| stonecutter_choice(&sent, recipe.network_id, remaining))
            .collect();
        assert_eq!(chosen, [None, Some(0)]);
    }

    #[test]
    fn static_stonecutter_recipe_id_resolves_to_bedrock_output() {
        let first = STONECUTTER_RECIPES[0];
        assert_eq!(stonecutter_recipe(&[], first.network_id), Some(first));
        assert_eq!(stonecutter_recipe(&[], 0), None);
    }
}
