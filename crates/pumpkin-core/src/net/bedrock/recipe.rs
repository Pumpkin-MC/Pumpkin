use super::{BedrockClient, OutgoingPacket};
use bytes::Bytes;
use pumpkin_data::item::{Item, JavaToBedrockItemMapping};
use pumpkin_data::loaded_tags;
use pumpkin_data::potion::Potion;
use pumpkin_data::tag::RegistryKey;
use pumpkin_protocol::{
    bedrock::{
        client::{
            BedrockContainerMix, BedrockDynamicRecipes, BedrockPotionMix, BedrockShapedRecipe,
            BedrockShapelessRecipe, BedrockSmithingTransformRecipe, BedrockSmithingTrimRecipe,
            CCraftingData, ItemDescriptorCount, RecipeUnlockRequirement,
            static_stonecutter_recipe_info,
        },
        network_item::{NetworkItemDescriptor, potion_aux_value},
    },
    codec::{
        recipe::{
            DynamicRecipe, OwnedBrewingRecipe, OwnedCookingRecipe, OwnedCookingRecipeType,
            OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult,
            OwnedSmithingTransformRecipe, OwnedSmithingTrimRecipe, OwnedStonecutterRecipe,
        },
        var_int::VarInt,
        var_uint::VarUInt,
    },
};

use crate::server::recipe::{DisabledVanillaRecipes, filter_dynamic_recipes_for_player};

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

// Never reuse a retired ID within a session. A client may still have a
// selection in flight when it receives a replacement crafting data packet.
fn dynamic_recipes_from_slice(
    dynamic: &[DynamicRecipe],
    network_id: &mut u32,
) -> (BedrockDynamicRecipes, Vec<SentBedrockStonecutterEntry>) {
    let mut out = BedrockDynamicRecipes::default();
    let mut sent = Vec::new();
    for recipe in dynamic {
        match recipe {
            DynamicRecipe::Crafting(crafting) => {
                append_dynamic_crafting_recipe(&mut out, crafting, network_id);
            }
            DynamicRecipe::Stonecutting(stonecutting) => {
                append_dynamic_stonecutter_recipe(
                    &mut out.shapeless,
                    &mut sent,
                    stonecutting,
                    network_id,
                );
            }
            DynamicRecipe::Cooking(cooking) => {
                append_dynamic_cooking_recipe(&mut out.shapeless, cooking, network_id);
            }
            DynamicRecipe::SmithingTransform(smithing) => {
                append_dynamic_smithing_transform_recipe(
                    &mut out.smithing_transform,
                    smithing,
                    network_id,
                );
            }
            DynamicRecipe::SmithingTrim(smithing) => {
                append_dynamic_smithing_trim_recipe(&mut out.smithing_trim, smithing, network_id);
            }
            DynamicRecipe::Brewing(brewing) => {
                append_dynamic_brewing_recipe(&mut out, brewing);
            }
            DynamicRecipe::SpecialCrafting(_) => {}
        }
    }
    (out, sent)
}

fn is_bedrock_vanilla_recipe_disabled(disabled: &DisabledVanillaRecipes, id: &str) -> bool {
    if disabled.all_disabled {
        return true;
    }
    if !disabled.has_any_disabled() {
        return false;
    }
    if disabled.is_disabled(id) {
        return true;
    }
    !id.contains(':') && disabled.is_disabled(&format!("minecraft:{id}"))
}

/// Snapshot entry for a dynamic stonecutter recipe sent to a Bedrock client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentBedrockStonecutterEntry {
    pub network_id: u32,
    pub recipe_id: String,
}

pub struct CraftingData {
    data: Bytes,
    stonecutter: Vec<SentBedrockStonecutterEntry>,
}

impl BedrockClient {
    // Order publication with the primary packet, after observers have run.
    fn queue_crafting_data(
        &self,
        packet: OutgoingPacket,
        len: usize,
        stonecutter: Vec<SentBedrockStonecutterEntry>,
    ) -> bool {
        let mut sent = self
            .sent_stonecutter_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.queue_outgoing(packet, len) {
            return false;
        }
        *sent = stonecutter;
        true
    }

    pub(crate) fn enqueue_crafting_data(&self, crafting: CraftingData) {
        if self.is_closed() {
            return;
        }
        let (primary, extras) = self.translate_outgoing(crafting.data, true);
        if let Some(data) = primary {
            let Some(len) = self.reserve_bytes(data.len()) else {
                return;
            };
            let packet = OutgoingPacket::normal(data, self.sub_client_id, self.id);
            if !self.queue_crafting_data(packet, len, crafting.stonecutter) {
                return;
            }
        }
        self.queue_extra_packets(extras);
    }

    pub(crate) async fn send_crafting_data(&self, crafting: CraftingData) {
        if self.is_closed() {
            return;
        }
        let translated = self.translate_outgoing_async(crafting.data, true).await;
        self.send_and_wait_translated(translated, |packet, len| {
            self.queue_crafting_data(packet, len, crafting.stonecutter)
        })
        .await;
    }
}

/// Serializes a full `CCraftingData` packet (`clean_recipes = true`) tailored to `player`,
/// omitting disabled vanilla recipes and permission-restricted dynamic recipes.
#[must_use]
pub fn serialize_crafting_data_for_player(
    client: &crate::net::bedrock::BedrockClient,
    server: &crate::server::Server,
    player: &crate::entity::player::Player,
) -> Option<CraftingData> {
    let recipes = server.recipe_manager.get_dynamic_recipes_internal();
    let visible = filter_dynamic_recipes_for_player(&recipes, server, player);
    let (dynamic, sent_stonecutter) = {
        let mut next = client
            .next_recipe_network_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        dynamic_recipes_from_slice(&visible, &mut next)
    };
    let disabled = server.recipe_manager.get_disabled_vanilla_recipes();
    let filter = |id: &str| is_bedrock_vanilla_recipe_disabled(&disabled, id);
    let packet = if disabled.all_disabled {
        CCraftingData::dynamic_only(dynamic, true)
    } else {
        CCraftingData::with_vanilla(
            dynamic,
            disabled
                .has_any_disabled()
                .then_some(&filter as &dyn Fn(&str) -> bool),
        )
        .ok()?
    };
    Some(CraftingData {
        data: client.serialize_packet(&packet).ok()?,
        stonecutter: sent_stonecutter,
    })
}

/// Resolves a Bedrock stonecutter `recipe_network_id` against the choices currently available
/// for `player`, using the client's sent dynamic stonecutter snapshot so concurrent recipe
/// additions or removals never shift a pending request onto a different recipe.
#[must_use]
pub fn resolve_stonecutter_choice_for_player(
    client: &crate::net::bedrock::BedrockClient,
    server: Option<&crate::server::Server>,
    recipe_id: u32,
    available: &[pumpkin_inventory::stonecutter_screen_handler::StonecutterRecipeChoice],
) -> Option<usize> {
    let disabled = server.map(|s| s.recipe_manager.get_disabled_vanilla_recipes());
    resolve_stonecutter_choice(
        &client
            .sent_stonecutter_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        disabled.as_ref(),
        recipe_id,
        available,
    )
}

fn resolve_stonecutter_choice(
    sent: &[SentBedrockStonecutterEntry],
    disabled: Option<&DisabledVanillaRecipes>,
    recipe_id: u32,
    available: &[pumpkin_inventory::stonecutter_screen_handler::StonecutterRecipeChoice],
) -> Option<usize> {
    let static_recipes = pumpkin_data::bedrock_recipe::STONECUTTER_RECIPES;
    if let Ok(index) = static_recipes.binary_search_by_key(&recipe_id, |entry| entry.network_id) {
        let info = static_stonecutter_recipe_info(recipe_id);
        if let Some(disabled) = disabled {
            if disabled.all_disabled {
                return None;
            }
            if disabled.has_any_disabled()
                && let Some((static_id, _)) = info
                && is_bedrock_vanilla_recipe_disabled(disabled, static_id)
            {
                return None;
            }
        }
        let (static_id, output_count) = info?;
        let entry = static_recipes[index];
        let norm_static = crate::server::recipe::normalize_recipe_id(static_id);
        if let Some(pos) = available
            .iter()
            .position(|r| crate::server::recipe::normalize_recipe_id(&r.recipe_id) == norm_static)
        {
            return Some(pos);
        }
        return available.iter().position(|r| {
            if r.count != output_count {
                return false;
            }
            let item_id = r
                .result_id
                .strip_prefix("minecraft:")
                .unwrap_or(&r.result_id);
            Item::from_registry_key(item_id)
                .and_then(|item| JavaToBedrockItemMapping::from_java_item_id(item.id))
                .is_some_and(|m| {
                    m.bedrock_item.id == entry.output_item_id
                        && m.bedrock_data == entry.output_aux_value
                })
        });
    }

    if recipe_id >= pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID {
        let entry = sent
            .binary_search_by_key(&recipe_id, |e| e.network_id)
            .ok()
            .and_then(|idx| sent.get(idx))?;
        let norm_sent = crate::server::recipe::normalize_recipe_id(&entry.recipe_id);
        return available
            .iter()
            .position(|r| crate::server::recipe::normalize_recipe_id(&r.recipe_id) == norm_sent);
    }

    None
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
        let count = long.saturating_mul(short).min(MAX_INGREDIENT_VARIANTS);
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
    let descriptor = NetworkItemDescriptor::from(&result.to_item_stack());
    (descriptor.id.0 != 0).then_some(descriptor)
}

fn next_network_id(network_id: &mut u32) -> Option<u32> {
    let current = *network_id;
    *network_id = current.checked_add(1)?;
    Some(current)
}

fn variant_recipe_id(base_id: Option<&str>, network_id: u32, expanded: bool) -> String {
    match base_id {
        Some(id) if expanded => format!("{id}_{network_id}"),
        Some(id) => id.to_string(),
        None => format!("pumpkin:dynamic_{network_id}"),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "handles shaped, shapeless, and transmute crafting variants in one match"
)]
fn append_dynamic_crafting_recipe(
    out: &mut BedrockDynamicRecipes,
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
            let Ok(width) = i32::try_from(
                pattern
                    .iter()
                    .map(|row| row.chars().count())
                    .max()
                    .unwrap_or(0),
            ) else {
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
            let variants = ingredient_variants(&options);
            let expanded = variants.len() > 1;
            for input in variants {
                let Some(net_id) = next_network_id(network_id) else {
                    break;
                };
                let id_str = variant_recipe_id(recipe_id.as_deref(), net_id, expanded);
                out.shaped.push(BedrockShapedRecipe {
                    recipe_id: id_str,
                    width: VarInt(width),
                    height: VarInt(height),
                    input,
                    output: vec![output.clone().into()],
                    uuid: [0, u64::from(net_id)],
                    block: "crafting_table".to_string(),
                    priority: VarInt(1),
                    assume_symmetry: true,
                    unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS),
                    recipe_network_id: VarUInt(net_id),
                });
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
                &mut out.shapeless,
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
                &mut out.shapeless,
                recipe_id.as_deref(),
                &options,
                result,
                network_id,
            );
        }
    }
}

fn append_dynamic_shapeless_entries(
    recipes: &mut Vec<BedrockShapelessRecipe>,
    recipe_id: Option<&str>,
    options: &[Vec<ItemDescriptorCount>],
    result: &OwnedRecipeResult,
    network_id: &mut u32,
) {
    let Some(output) = owned_output_descriptor(result) else {
        return;
    };
    let variants = ingredient_variants(options);
    let expanded = variants.len() > 1;
    for input in variants {
        let Some(net_id) = next_network_id(network_id) else {
            break;
        };
        let id_str = variant_recipe_id(recipe_id, net_id, expanded);
        recipes.push(BedrockShapelessRecipe {
            recipe_id: id_str,
            input,
            output: vec![output.clone().into()],
            uuid: [0, u64::from(net_id)],
            block: "crafting_table".to_string(),
            priority: VarInt(1),
            unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS),
            recipe_network_id: VarUInt(net_id),
        });
    }
}

fn append_dynamic_stonecutter_recipe(
    recipes: &mut Vec<BedrockShapelessRecipe>,
    sent: &mut Vec<SentBedrockStonecutterEntry>,
    recipe: &OwnedStonecutterRecipe,
    network_id: &mut u32,
) {
    let options = owned_ingredient_options(&recipe.ingredient);
    let Some(output) = owned_output_descriptor(&recipe.result) else {
        return;
    };
    let variants = ingredient_variants(&[options]);
    let expanded = variants.len() > 1;
    for input in variants {
        let Some(net_id) = next_network_id(network_id) else {
            break;
        };
        sent.push(SentBedrockStonecutterEntry {
            network_id: net_id,
            recipe_id: recipe.recipe_id.clone(),
        });
        recipes.push(BedrockShapelessRecipe {
            recipe_id: variant_recipe_id(Some(&recipe.recipe_id), net_id, expanded),
            input,
            output: vec![output.clone().into()],
            uuid: [0, u64::from(net_id)],
            block: "stonecutter".to_string(),
            priority: VarInt(1),
            unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS),
            recipe_network_id: VarUInt(net_id),
        });
    }
}

fn append_dynamic_cooking_recipe(
    recipes: &mut Vec<BedrockShapelessRecipe>,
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
    let expanded = blocks.len().saturating_mul(variants.len()) > 1;
    for &block in blocks {
        for input in &variants {
            let Some(net_id) = next_network_id(network_id) else {
                return;
            };
            recipes.push(BedrockShapelessRecipe {
                recipe_id: variant_recipe_id(Some(&inner.recipe_id), net_id, expanded),
                input: input.clone(),
                output: vec![output.clone().into()],
                uuid: [0, u64::from(net_id)],
                block: block.to_string(),
                priority: VarInt(0),
                unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS),
                recipe_network_id: VarUInt(net_id),
            });
        }
    }
}

fn append_dynamic_smithing_transform_recipe(
    recipes: &mut Vec<BedrockSmithingTransformRecipe>,
    recipe: &OwnedSmithingTransformRecipe,
    network_id: &mut u32,
) {
    let options = [
        owned_ingredient_options(&recipe.template),
        owned_ingredient_options(&recipe.base),
        owned_ingredient_options(&recipe.addition),
    ];
    let Some(output) = owned_output_descriptor(&recipe.result) else {
        return;
    };
    let variants = ingredient_variants(&options);
    let expanded = variants.len() > 1;
    for variant in variants {
        let [template, base, addition] = variant.as_slice() else {
            continue;
        };
        let Some(net_id) = next_network_id(network_id) else {
            break;
        };
        recipes.push(BedrockSmithingTransformRecipe {
            recipe_id: variant_recipe_id(Some(&recipe.recipe_id), net_id, expanded),
            template: template.clone(),
            base: base.clone(),
            addition: addition.clone(),
            output: output.clone().into(),
            block: "smithing_table".to_string(),
            recipe_network_id: VarUInt(net_id),
        });
    }
}

fn append_dynamic_smithing_trim_recipe(
    recipes: &mut Vec<BedrockSmithingTrimRecipe>,
    recipe: &OwnedSmithingTrimRecipe,
    network_id: &mut u32,
) {
    let options = [
        owned_ingredient_options(&recipe.template),
        owned_ingredient_options(&recipe.base),
        owned_ingredient_options(&recipe.addition),
    ];
    let variants = ingredient_variants(&options);
    let expanded = variants.len() > 1;
    for variant in variants {
        let [template, base, addition] = variant.as_slice() else {
            continue;
        };
        let Some(net_id) = next_network_id(network_id) else {
            break;
        };
        recipes.push(BedrockSmithingTrimRecipe {
            recipe_id: variant_recipe_id(Some(&recipe.recipe_id), net_id, expanded),
            template: template.clone(),
            base: base.clone(),
            addition: addition.clone(),
            block: "smithing_table".to_string(),
            recipe_network_id: VarUInt(net_id),
        });
    }
}

fn bedrock_mapping(identifier: &str) -> Option<&'static JavaToBedrockItemMapping> {
    JavaToBedrockItemMapping::from_java_item_id(Item::from_registry_key(identifier)?.id)
}

fn bedrock_item_id_meta(identifier: &str) -> Option<(i32, i32)> {
    let mapping = bedrock_mapping(identifier)?;
    Some((
        i32::from(mapping.bedrock_item.id),
        mapping.bedrock_data.cast_signed(),
    ))
}

fn expand_brewing_reagents(ingredient: &OwnedRecipeIngredient) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let mut push = |pair: (i32, i32)| {
        if !out.contains(&pair) {
            out.push(pair);
        }
    };
    match ingredient {
        OwnedRecipeIngredient::Simple(identifier)
        | OwnedRecipeIngredient::CustomData {
            item: identifier, ..
        } => {
            if let Some(pair) = bedrock_item_id_meta(identifier) {
                push(pair);
            }
        }
        OwnedRecipeIngredient::Tagged(tag) => {
            let tag = tag.strip_prefix('#').unwrap_or(tag);
            for &id in loaded_tags::ids(RegistryKey::Item, tag)
                .unwrap_or_default()
                .iter()
            {
                if let Some(item) = Item::from_id(id)
                    && let Some(pair) = bedrock_item_id_meta(item.registry_key)
                {
                    push(pair);
                }
            }
        }
        OwnedRecipeIngredient::OneOf(identifiers) => {
            for identifier in identifiers {
                if let Some(pair) = bedrock_item_id_meta(identifier) {
                    push(pair);
                }
            }
        }
        OwnedRecipeIngredient::Exact(stack) => {
            if !stack.is_empty()
                && let Some(pair) = bedrock_item_id_meta(stack.item.registry_key)
            {
                push(pair);
            }
        }
        OwnedRecipeIngredient::ExactOneOf(stacks) => {
            for stack in stacks {
                if !stack.is_empty()
                    && let Some(pair) = bedrock_item_id_meta(stack.item.registry_key)
                {
                    push(pair);
                }
            }
        }
    }
    out
}

fn append_dynamic_brewing_recipe(out: &mut BedrockDynamicRecipes, recipe: &OwnedBrewingRecipe) {
    let Some(input) = bedrock_mapping(&recipe.input_item) else {
        return;
    };
    let Some(output) = bedrock_mapping(&recipe.output_item) else {
        return;
    };
    let input_id = i32::from(input.bedrock_item.id);
    let output_id = i32::from(output.bedrock_item.id);
    let reagents = expand_brewing_reagents(&recipe.reagent);
    if reagents.is_empty() {
        return;
    }

    if recipe.input_potion.is_none() && recipe.output_potion.is_none() {
        for (reagent_id, _) in reagents {
            out.container_mixes.push(BedrockContainerMix {
                input_id: VarInt(input_id),
                reagent_id: VarInt(reagent_id),
                output_id: VarInt(output_id),
            });
        }
        return;
    }

    let input_ids = match recipe.input_potion.as_deref() {
        Some(name) => {
            let Some(potion) = OwnedBrewingRecipe::potion(name) else {
                return;
            };
            std::slice::from_ref(&potion.bedrock_id)
        }
        None => Potion::BEDROCK_IDS,
    };
    let output_meta = match recipe.output_potion.as_deref() {
        Some(name) => {
            let Some(potion) = OwnedBrewingRecipe::potion(name) else {
                return;
            };
            Some(potion.bedrock_id)
        }
        None => None,
    };
    for &input_meta in input_ids {
        for &(reagent_id, reagent_meta) in &reagents {
            out.potion_mixes.push(BedrockPotionMix {
                input_id: VarInt(input_id),
                input_meta: VarInt(potion_aux_value(input, input_meta).cast_signed()),
                reagent_id: VarInt(reagent_id),
                reagent_meta: VarInt(reagent_meta),
                output_id: VarInt(output_id),
                output_meta: VarInt(
                    potion_aux_value(output, output_meta.unwrap_or(input_meta)).cast_signed(),
                ),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use pumpkin_protocol::{
        bedrock::client::{ItemDescriptorCount, RecipeItemDescriptor},
        codec::recipe::OwnedRecipeIngredient,
    };

    use super::{MAX_INGREDIENT_VARIANTS, ingredient_variants, owned_ingredient_options};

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

    fn sample_all_dynamic_recipes() -> Vec<pumpkin_protocol::codec::recipe::DynamicRecipe> {
        use pumpkin_data::recipes::RecipeCategoryTypes;
        use pumpkin_protocol::codec::recipe::{
            DynamicRecipe, OwnedBrewingRecipe, OwnedCookingRecipe, OwnedCookingRecipeType,
            OwnedCraftingRecipe, OwnedRecipeResult, OwnedSmithingTransformRecipe,
            OwnedSmithingTrimRecipe, OwnedStonecutterRecipe,
        };

        vec![
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped {
                recipe_id: Some("test:shaped".into()),
                category: RecipeCategoryTypes::Misc,
                group: None,
                show_notification: true,
                key: vec![('A', OwnedRecipeIngredient::Simple("minecraft:stick".into()))],
                pattern: vec!["A".into()],
                result: OwnedRecipeResult::from_id_count("minecraft:diamond".into(), 1),
                remainders: vec![],
                permission: None,
            }),
            DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
                recipe_id: Some("test:shapeless".into()),
                category: RecipeCategoryTypes::Misc,
                group: None,
                show_notification: true,
                ingredients: vec![OwnedRecipeIngredient::Simple("minecraft:stick".into())],
                result: OwnedRecipeResult::from_id_count("minecraft:emerald".into(), 1),
                remainders: vec![],
                permission: None,
            }),
            DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(OwnedCookingRecipe {
                recipe_id: "test:smelting".into(),
                category: RecipeCategoryTypes::Misc,
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:cobblestone".into()),
                cooking_time: 200,
                experience: 0.1,
                result: OwnedRecipeResult::from_id_count("minecraft:stone".into(), 1),
                permission: None,
            })),
            DynamicRecipe::Cooking(OwnedCookingRecipeType::CampfireCooking(
                OwnedCookingRecipe {
                    recipe_id: "test:campfire".into(),
                    category: RecipeCategoryTypes::Food,
                    group: None,
                    ingredient: OwnedRecipeIngredient::Simple("minecraft:beef".into()),
                    cooking_time: 600,
                    experience: 0.35,
                    result: OwnedRecipeResult::from_id_count("minecraft:cooked_beef".into(), 1),
                    permission: None,
                },
            )),
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: "test:stonecut".into(),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:stone".into()),
                result: OwnedRecipeResult::from_id_count("minecraft:stone_bricks".into(), 1),
                permission: None,
            }),
            DynamicRecipe::SmithingTransform(OwnedSmithingTransformRecipe {
                recipe_id: "test:smithing_transform".into(),
                template: OwnedRecipeIngredient::Simple("minecraft:stick".into()),
                base: OwnedRecipeIngredient::Simple("minecraft:iron_sword".into()),
                addition: OwnedRecipeIngredient::Simple("minecraft:diamond".into()),
                result: OwnedRecipeResult::from_id_count("minecraft:diamond_sword".into(), 1),
                permission: None,
            }),
            DynamicRecipe::SmithingTrim(OwnedSmithingTrimRecipe {
                recipe_id: "test:smithing_trim".into(),
                template: OwnedRecipeIngredient::Simple("minecraft:stick".into()),
                base: OwnedRecipeIngredient::Simple("minecraft:diamond_chestplate".into()),
                addition: OwnedRecipeIngredient::Simple("minecraft:gold_ingot".into()),
                pattern: "minecraft:coast".into(),
                permission: None,
            }),
            DynamicRecipe::Brewing(OwnedBrewingRecipe {
                recipe_id: "test:potion_mix".into(),
                input_item: "minecraft:potion".into(),
                input_potion: Some("minecraft:water".into()),
                reagent: OwnedRecipeIngredient::Simple("minecraft:diamond".into()),
                output_item: "minecraft:tipped_arrow".into(),
                output_potion: Some("minecraft:healing".into()),
                permission: None,
            }),
            DynamicRecipe::Brewing(OwnedBrewingRecipe {
                recipe_id: "test:container_mix".into(),
                input_item: "minecraft:potion".into(),
                input_potion: None,
                reagent: OwnedRecipeIngredient::Simple("minecraft:emerald".into()),
                output_item: "minecraft:splash_potion".into(),
                output_potion: None,
                permission: None,
            }),
        ]
    }

    #[test]
    fn dynamic_recipes_all_types_have_unique_non_colliding_network_ids() {
        use std::collections::HashSet;

        use pumpkin_protocol::{bedrock::client::CCraftingData, serial::PacketWrite};

        let dynamic = sample_all_dynamic_recipes();
        let mut next = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let (built, _) = super::dynamic_recipes_from_slice(&dynamic, &mut next);
        assert_eq!(built.shaped.len(), 1);
        // shapeless + smelting + campfire(2 blocks) + stonecutter = 5
        assert_eq!(built.shapeless.len(), 5);
        assert_eq!(built.smithing_transform.len(), 1);
        assert_eq!(built.smithing_trim.len(), 1);
        assert_eq!(built.potion_mixes.len(), 1);
        assert_eq!(built.potion_mixes[0].output_meta.0, 22);
        assert_eq!(built.container_mixes.len(), 1);

        let min_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let mut seen = HashSet::new();
        for id in built
            .shaped
            .iter()
            .map(|r| r.recipe_network_id.0)
            .chain(built.shapeless.iter().map(|r| r.recipe_network_id.0))
            .chain(
                built
                    .smithing_transform
                    .iter()
                    .map(|r| r.recipe_network_id.0),
            )
            .chain(built.smithing_trim.iter().map(|r| r.recipe_network_id.0))
        {
            assert!(id >= min_id, "dynamic id {id} collided with static range");
            assert!(seen.insert(id), "duplicate dynamic network id {id}");
        }

        let packet = CCraftingData::with_vanilla(built, None).unwrap();
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();
        assert!(!encoded.is_empty());
    }

    #[test]
    fn stonecutter_resync_retires_old_ids_and_preserves_numeric_suffixes() {
        use pumpkin_inventory::stonecutter_screen_handler::StonecutterRecipeChoice;
        use pumpkin_protocol::codec::recipe::{
            DynamicRecipe, OwnedRecipeResult, OwnedStonecutterRecipe,
        };

        let mut next = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let recipe_id = format!("test:cut_{next}");
        let recipe = DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
            recipe_id: recipe_id.clone(),
            group: None,
            ingredient: OwnedRecipeIngredient::Simple("minecraft:stone".into()),
            result: OwnedRecipeResult::from_id_count("minecraft:emerald".into(), 1),
            permission: None,
        });
        let choices = [StonecutterRecipeChoice {
            recipe_id,
            result_id: "minecraft:emerald".into(),
            count: 1,
            components: &[],
            assembled_stack: None,
            permission: None,
        }];
        let (first, sent) =
            super::dynamic_recipes_from_slice(std::slice::from_ref(&recipe), &mut next);
        let old_id = first.shapeless[0].recipe_network_id.0;
        assert_eq!(
            super::resolve_stonecutter_choice(&sent, None, old_id, &choices),
            Some(0)
        );
        let (_, replacement) = super::dynamic_recipes_from_slice(&[recipe], &mut next);
        assert_eq!(
            super::resolve_stonecutter_choice(&replacement, None, old_id, &choices),
            None
        );
    }
}
