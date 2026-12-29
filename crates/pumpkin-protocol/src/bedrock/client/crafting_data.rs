use crate::{
    bedrock::network_item::NetworkItemInstanceDescriptor,
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};
use pumpkin_data::{
    item::{Item, JavaToBedrockItemMapping},
    recipes::{
        CookingRecipeKind, CookingRecipeType, CraftingRecipeTypes, RECIPES_COOKING,
        RECIPES_CRAFTING, RECIPES_SMITHING_TRANSFORM, RECIPES_STONECUTTING, RecipeIngredientTypes,
        get_cooking_recipe_with_ingredient,
    },
};
use pumpkin_macros::packet;
use std::{
    collections::HashMap,
    io::{Cursor, Error, ErrorKind, Write},
    sync::OnceLock,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeItemDescriptor {
    Empty,
    Item {
        identifier: String,
        metadata_value: i32,
    },
    Tag(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct ItemDescriptorCount {
    pub descriptor: RecipeItemDescriptor,
    pub count: VarInt,
}

impl ItemDescriptorCount {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            descriptor: RecipeItemDescriptor::Empty,
            count: VarInt(0),
        }
    }

    #[must_use]
    pub const fn item(identifier: String, metadata_value: i32) -> Self {
        Self {
            descriptor: RecipeItemDescriptor::Item {
                identifier,
                metadata_value,
            },
            count: VarInt(1),
        }
    }

    #[must_use]
    pub const fn tag(identifier: String) -> Self {
        Self {
            descriptor: RecipeItemDescriptor::Tag(identifier),
            count: VarInt(1),
        }
    }
}

impl PacketWrite for RecipeItemDescriptor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        const WILDCARD: VarInt = VarInt(i16::MAX as i32);
        match self {
            Self::Empty => {
                VarUInt(0).write(writer)?;
                WILDCARD.write(writer)
            }
            Self::Item {
                identifier,
                metadata_value,
            } => {
                VarUInt(1).write(writer)?;
                "name".write(writer)?;
                identifier.write(writer)?;
                VarInt(*metadata_value).write(writer)
            }
            Self::Tag(identifier) => {
                VarUInt(1).write(writer)?;
                "item_tag".write(writer)?;
                identifier.write(writer)?;
                WILDCARD.write(writer)
            }
        }
    }
}

#[derive(Clone, Debug, PacketWrite)]
pub struct RecipeUnlockRequirement {
    context: VarInt,
    has_ingredients: bool,
}

impl RecipeUnlockRequirement {
    pub const ALWAYS: Self = Self {
        context: VarInt(1),
        has_ingredients: false,
    };
}

#[derive(Clone, Debug, PacketWrite)]
pub struct BedrockShapelessRecipe {
    pub recipe_id: String,
    pub input: Vec<ItemDescriptorCount>,
    pub output: Vec<NetworkItemInstanceDescriptor>,
    pub uuid: [u64; 2],
    pub block: String,
    pub priority: VarInt,
    pub unlock_requirement: Option<RecipeUnlockRequirement>,
    pub recipe_network_id: VarUInt,
}

#[derive(Clone, Debug, PacketWrite)]
pub struct BedrockShapedRecipe {
    pub recipe_id: String,
    pub width: VarInt,
    pub height: VarInt,
    pub input: Vec<ItemDescriptorCount>,
    pub output: Vec<NetworkItemInstanceDescriptor>,
    pub uuid: [u64; 2],
    pub block: String,
    pub priority: VarInt,
    pub assume_symmetry: bool,
    pub unlock_requirement: Option<RecipeUnlockRequirement>,
    pub recipe_network_id: VarUInt,
}

#[derive(Clone, Debug, PacketWrite)]
pub struct BedrockSmithingTransformRecipe {
    pub recipe_id: String,
    pub template: ItemDescriptorCount,
    pub base: ItemDescriptorCount,
    pub addition: ItemDescriptorCount,
    pub output: NetworkItemInstanceDescriptor,
    pub block: String,
    pub recipe_network_id: VarUInt,
}

#[derive(Clone, Debug, PacketWrite)]
pub struct BedrockSmithingTrimRecipe {
    pub recipe_id: String,
    pub template: ItemDescriptorCount,
    pub base: ItemDescriptorCount,
    pub addition: ItemDescriptorCount,
    pub block: String,
    pub recipe_network_id: VarUInt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
pub struct BedrockPotionMix {
    pub input_id: VarInt,
    pub input_meta: VarInt,
    pub reagent_id: VarInt,
    pub reagent_meta: VarInt,
    pub output_id: VarInt,
    pub output_meta: VarInt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
pub struct BedrockContainerMix {
    pub input_id: VarInt,
    pub reagent_id: VarInt,
    pub output_id: VarInt,
}

/// Collection of dynamic Bedrock recipes across all `CCraftingData` sections.
#[derive(Clone, Debug, Default)]
pub struct BedrockDynamicRecipes {
    pub shaped: Vec<BedrockShapedRecipe>,
    pub shapeless: Vec<BedrockShapelessRecipe>,
    pub smithing_transform: Vec<BedrockSmithingTransformRecipe>,
    pub smithing_trim: Vec<BedrockSmithingTrimRecipe>,
    pub potion_mixes: Vec<BedrockPotionMix>,
    pub container_mixes: Vec<BedrockContainerMix>,
}

struct StaticNamedEntry {
    id: &'static str,
    network_id: u32,
    first_output_count: u8,
    raw: &'static [u8],
}

struct StaticCraftingSections {
    shaped: Vec<StaticNamedEntry>,
    shapeless: Vec<StaticNamedEntry>,
    multi_section: &'static [u8],
    user_data_shapeless: Vec<StaticNamedEntry>,
    user_data_raw: &'static [u8],
    smithing_transform: Vec<StaticNamedEntry>,
    transform_raw: &'static [u8],
    smithing_trim: Vec<StaticNamedEntry>,
    trim_raw: &'static [u8],
    potion_mixes_raw: &'static [u8],
    container_mixes_raw: &'static [u8],
}

fn advance_cursor(bytes: &[u8], cursor: &mut Cursor<&[u8]>, len: usize) -> Result<usize, Error> {
    let start = usize::try_from(cursor.position())
        .map_err(|_| Error::new(ErrorKind::InvalidData, "cursor overflow"))?;
    let end = start
        .checked_add(len)
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "slice length overflow"))?;
    if end > bytes.len() {
        return Err(Error::new(
            ErrorKind::UnexpectedEof,
            "unexpected EOF in static bedrock recipe data",
        ));
    }
    cursor.set_position(end as u64);
    Ok(start)
}

fn read_static_str(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<&'static str, Error> {
    let len = VarUInt::read(cursor)?.0 as usize;
    let start = advance_cursor(bytes, cursor, len)?;
    std::str::from_utf8(&bytes[start..start + len])
        .map_err(|_| Error::new(ErrorKind::InvalidData, "invalid UTF-8 in recipe string"))
}

fn read_static_ingredient(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<Option<(&'static str, &'static str)>, Error> {
    let ingredient = match VarUInt::read(cursor)?.0 {
        0 => None,
        1 => Some((
            read_static_str(bytes, cursor)?,
            read_static_str(bytes, cursor)?,
        )),
        _ => {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "unexpected static bedrock ingredient type",
            ));
        }
    };
    let _ = VarInt::read(cursor)?;
    let _ = VarInt::read(cursor)?;
    Ok(ingredient)
}

fn read_static_output(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<(Option<&'static JavaToBedrockItemMapping>, u8), Error> {
    let id = VarInt::read(cursor)?.0;
    if id == 0 {
        return Ok((None, 0));
    }
    let stack_size = u16::read(cursor)?;
    let aux = VarUInt::read(cursor)?.0;
    let _ = VarInt::read(cursor)?;
    let user_data_len = VarUInt::read(cursor)?.0 as usize;
    let _ = advance_cursor(bytes, cursor, user_data_len)?;
    let item = i16::try_from(id)
        .ok()
        .and_then(|id| JavaToBedrockItemMapping::from_bedrock(id, aux));
    Ok((item, u8::try_from(stack_size).unwrap_or(0)))
}

fn skip_unlock_requirement(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<(), Error> {
    if bool::read(cursor)? {
        let _ = VarInt::read(cursor)?;
        if bool::read(cursor)? {
            let count = VarUInt::read(cursor)?.0;
            for _ in 0..count {
                let _ = read_static_ingredient(bytes, cursor)?;
            }
        }
    }
    Ok(())
}

// Java items can share a Bedrock ID and data value (e.g. stick and debug stick).
// Index only craftable results, using the same forward mapping as dynamic recipes.
type CraftingIndex = HashMap<(i16, u32), Vec<(&'static CraftingRecipeTypes, u8)>>;

fn bedrock_item(id: &str) -> Option<&'static JavaToBedrockItemMapping> {
    JavaToBedrockItemMapping::from_java_item_id(Item::from_registry_key(id)?.id)
}

fn crafting_index() -> CraftingIndex {
    let mut index = CraftingIndex::new();
    for recipe in RECIPES_CRAFTING {
        let (CraftingRecipeTypes::CraftingShaped { result, .. }
        | CraftingRecipeTypes::CraftingShapeless { result, .. }
        | CraftingRecipeTypes::CraftingTransmute { result, .. }) = recipe
        else {
            continue;
        };
        if let Some(item) = bedrock_item(result.id) {
            index
                .entry((item.bedrock_item.id, item.bedrock_data))
                .or_default()
                .push((recipe, result.count));
        }
    }
    index
}

fn crafting_recipe_id(
    candidates: &[(&'static CraftingRecipeTypes, u8)],
    count: u8,
    inputs: &[(&str, &str)],
) -> Option<&'static str> {
    fn unique(
        mut recipes: impl Iterator<Item = &'static CraftingRecipeTypes>,
    ) -> Option<&'static str> {
        let recipe = recipes.next()?;
        recipes.next().is_none().then_some(recipe.recipe_id())
    }

    // The two editions can award different quantities for the same recipe.
    if let [(recipe, _)] = candidates {
        return Some(recipe.recipe_id());
    }

    // A single-item conversion can be shaped on Bedrock and shapeless on Java.
    // Compare occupied slots first, then distinguish equal-sized recipes by item.
    let by_count = candidates
        .iter()
        .filter_map(|&(recipe, n)| (n == count).then_some(recipe));
    // Bedrock dyes a batch of carpets where Java dyes one. When no output count
    // matches, require the same ingredients in both directions, ignoring repeats.
    if by_count.clone().next().is_none() {
        let matches = |ingredient: &RecipeIngredientTypes, input: &(&str, &str)| {
            let is_item = |id: &str| {
                bedrock_item(id)
                    .is_some_and(|item| *input == ("name", item.bedrock_item.registry_key))
            };
            match ingredient {
                RecipeIngredientTypes::Simple(id) => is_item(id),
                RecipeIngredientTypes::OneOf(ids) => ids.iter().any(|id| is_item(id)),
                RecipeIngredientTypes::Tagged(_) => false,
            }
        };
        return unique(candidates.iter().filter_map(|&(recipe, _)| {
            let CraftingRecipeTypes::CraftingShapeless { ingredients, .. } = recipe else {
                return None;
            };
            let same_items = ingredients
                .iter()
                .all(|ingredient| inputs.iter().any(|input| matches(ingredient, input)))
                && inputs.iter().all(|input| {
                    ingredients
                        .iter()
                        .any(|ingredient| matches(ingredient, input))
                });
            same_items.then_some(recipe)
        }));
    }
    if let Some(id) = unique(by_count.clone()) {
        return Some(id);
    }
    let by_size = by_count.filter(|recipe| match recipe {
        CraftingRecipeTypes::CraftingShaped { pattern, .. } => {
            pattern
                .iter()
                .flat_map(|row| row.bytes())
                .filter(|&b| b != b' ')
                .count()
                == inputs.len()
        }
        CraftingRecipeTypes::CraftingShapeless { ingredients, .. } => {
            ingredients.len() == inputs.len()
        }
        _ => false,
    });
    if let Some(id) = unique(by_size.clone()) {
        return Some(id);
    }
    let matches = |ingredient: &RecipeIngredientTypes| match ingredient {
        RecipeIngredientTypes::Simple(id) => bedrock_item(id)
            .is_some_and(|item| inputs.contains(&("name", item.bedrock_item.registry_key))),
        _ => true,
    };
    unique(by_size.filter(|recipe| match recipe {
        CraftingRecipeTypes::CraftingShaped { key, .. } => {
            key.iter().all(|(_, ingredient)| matches(ingredient))
        }
        CraftingRecipeTypes::CraftingShapeless { ingredients, .. } => {
            ingredients.iter().all(matches)
        }
        _ => false,
    }))
}

fn java_recipe_id(
    index: &CraftingIndex,
    block: &str,
    inputs: &[(&str, &str)],
    output: Option<&JavaToBedrockItemMapping>,
    count: u8,
) -> Option<&'static str> {
    if block == "crafting_table" {
        let item = output?;
        let candidates = index.get(&(item.bedrock_item.id, item.bedrock_data))?;
        return crafting_recipe_id(candidates, count, inputs);
    }
    let &(descriptor, id) = inputs.first()?;
    if descriptor == "item_tag" && block == "furnace" {
        return RECIPES_COOKING.iter().find_map(|recipe| {
            if let CookingRecipeType::Smelting(recipe) = recipe
                && let RecipeIngredientTypes::Tagged(tag) = recipe.ingredient
                && tag.strip_prefix('#') == Some(id)
            {
                return Some(recipe.recipe_id);
            }
            None
        });
    }
    let input = Item::from_registry_key(id)?;
    let kind = match block {
        "furnace" => CookingRecipeKind::Smelting,
        "blast_furnace" => CookingRecipeKind::Blasting,
        "smoker" => CookingRecipeKind::Smoking,
        "campfire" | "soul_campfire" => CookingRecipeKind::CampfireCooking,
        "stonecutter" => {
            let output = output?.java_item;
            return RECIPES_STONECUTTING.iter().find_map(|recipe| {
                (recipe.result.count == count
                    && Item::from_registry_key(recipe.result.id) == Some(output)
                    && recipe.ingredient.match_item(input))
                .then_some(recipe.recipe_id)
            });
        }
        _ => return None,
    };
    Some(get_cooking_recipe_with_ingredient(input, kind)?.recipe_id)
}

fn parse_crafting_entry(
    index: &CraftingIndex,
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
    shaped: bool,
) -> Result<StaticNamedEntry, Error> {
    let start = cursor.position() as usize;
    let wire_id = read_static_str(bytes, cursor)?;
    if shaped {
        let _ = VarInt::read(cursor)?;
        let _ = VarInt::read(cursor)?;
    }
    let in_len = VarUInt::read(cursor)?.0;
    let mut inputs = Vec::with_capacity(in_len as usize);
    for _ in 0..in_len {
        if let Some(id) = read_static_ingredient(bytes, cursor)? {
            inputs.push(id);
        }
    }
    let out_len = VarUInt::read(cursor)?.0;
    let mut first = (None, 0);
    for i in 0..out_len {
        let output = read_static_output(bytes, cursor)?;
        if i == 0 {
            first = output;
        }
    }
    let _ = advance_cursor(bytes, cursor, 16)?;
    let block = read_static_str(bytes, cursor)?;
    let _ = VarInt::read(cursor)?;
    if shaped {
        let _ = bool::read(cursor)?;
    }
    skip_unlock_requirement(bytes, cursor)?;
    let network_id = VarUInt::read(cursor)?.0;
    let end = cursor.position() as usize;
    Ok(StaticNamedEntry {
        id: java_recipe_id(index, block, &inputs, first.0, first.1).unwrap_or(wire_id),
        network_id,
        first_output_count: first.1,
        raw: &bytes[start..end],
    })
}

fn parse_smithing_transform_entry(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<StaticNamedEntry, Error> {
    let start = cursor.position() as usize;
    let id = read_static_str(bytes, cursor)?;
    let _ = read_static_ingredient(bytes, cursor)?;
    let _ = read_static_ingredient(bytes, cursor)?;
    let _ = read_static_ingredient(bytes, cursor)?;
    let (output, first_output_count) = read_static_output(bytes, cursor)?;
    let output = output.map(|item| item.java_item);
    let id = RECIPES_SMITHING_TRANSFORM
        .iter()
        .find(|recipe| output.is_some() && Item::from_registry_key(recipe.result.id) == output)
        .map_or(id, |recipe| recipe.recipe_id);
    let _ = read_static_str(bytes, cursor)?;
    let network_id = VarUInt::read(cursor)?.0;
    let end = cursor.position() as usize;
    Ok(StaticNamedEntry {
        id,
        network_id,
        first_output_count,
        raw: &bytes[start..end],
    })
}

fn parse_smithing_trim_entry(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<StaticNamedEntry, Error> {
    let start = cursor.position() as usize;
    let id = read_static_str(bytes, cursor)?;
    let _ = read_static_ingredient(bytes, cursor)?;
    let _ = read_static_ingredient(bytes, cursor)?;
    let _ = read_static_ingredient(bytes, cursor)?;
    let _ = read_static_str(bytes, cursor)?;
    let network_id = VarUInt::read(cursor)?.0;
    let end = cursor.position() as usize;
    Ok(StaticNamedEntry {
        id,
        network_id,
        first_output_count: 0,
        raw: &bytes[start..end],
    })
}

impl StaticCraftingSections {
    fn parse() -> Result<Self, Error> {
        let index = crafting_index();
        let shaped_bytes: &'static [u8] = pumpkin_data::bedrock_recipe::SHAPED_RECIPES;
        let mut cursor = Cursor::new(shaped_bytes);
        let mut shaped = Vec::with_capacity(pumpkin_data::bedrock_recipe::SHAPED_COUNT as usize);
        for _ in 0..pumpkin_data::bedrock_recipe::SHAPED_COUNT {
            shaped.push(parse_crafting_entry(
                &index,
                shaped_bytes,
                &mut cursor,
                true,
            )?);
        }

        let shapeless_bytes: &'static [u8] = pumpkin_data::bedrock_recipe::SHAPELESS_RECIPES;
        let mut cursor = Cursor::new(shapeless_bytes);
        let mut shapeless =
            Vec::with_capacity(pumpkin_data::bedrock_recipe::SHAPELESS_COUNT as usize);
        for _ in 0..pumpkin_data::bedrock_recipe::SHAPELESS_COUNT {
            shapeless.push(parse_crafting_entry(
                &index,
                shapeless_bytes,
                &mut cursor,
                false,
            )?);
        }

        let tail: &'static [u8] = pumpkin_data::bedrock_recipe::TAIL_SECTIONS;
        let mut cursor = Cursor::new(tail);

        // [2] multi_recipes
        let multi_len = VarUInt::read(&mut cursor)?.0;
        let multi_start = cursor.position() as usize;
        for _ in 0..multi_len {
            let _ = advance_cursor(tail, &mut cursor, 16)?;
            let _ = VarUInt::read(&mut cursor)?;
        }
        let multi_end = cursor.position() as usize;
        let multi_section = &tail[multi_start..multi_end];

        // [3] user_data_shapeless_recipes
        let user_data_len = VarUInt::read(&mut cursor)?.0;
        let start = cursor.position() as usize;
        let mut user_data_shapeless = Vec::with_capacity(user_data_len as usize);
        for _ in 0..user_data_len {
            user_data_shapeless.push(parse_crafting_entry(&index, tail, &mut cursor, false)?);
        }
        let user_data_raw = &tail[start..cursor.position() as usize];

        // [4] shapeless_chemistry_recipes + [5] shaped_chemistry_recipes (both empty in static data)
        if VarUInt::read(&mut cursor)?.0 != 0 || VarUInt::read(&mut cursor)?.0 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unexpected chemistry recipes in static Bedrock crafting data",
            ));
        }

        // [6] smithing_transform_recipes
        let smithing_transform_len = VarUInt::read(&mut cursor)?.0;
        let start = cursor.position() as usize;
        let mut smithing_transform = Vec::with_capacity(smithing_transform_len as usize);
        for _ in 0..smithing_transform_len {
            smithing_transform.push(parse_smithing_transform_entry(tail, &mut cursor)?);
        }
        let transform_raw = &tail[start..cursor.position() as usize];

        // [7] smithing_trim_recipes
        let smithing_trim_len = VarUInt::read(&mut cursor)?.0;
        let start = cursor.position() as usize;
        let mut smithing_trim = Vec::with_capacity(smithing_trim_len as usize);
        for _ in 0..smithing_trim_len {
            smithing_trim.push(parse_smithing_trim_entry(tail, &mut cursor)?);
        }
        let trim_raw = &tail[start..cursor.position() as usize];

        // [8] potion_mixes
        let potion_mix_len = VarUInt::read(&mut cursor)?.0;
        let potion_start = cursor.position() as usize;
        for _ in 0..potion_mix_len {
            for _ in 0..6 {
                let _ = VarInt::read(&mut cursor)?;
            }
        }
        let potion_end = cursor.position() as usize;
        let potion_mixes_raw = &tail[potion_start..potion_end];

        // [9] container_mixes
        let container_mix_len = VarUInt::read(&mut cursor)?.0;
        let container_start = cursor.position() as usize;
        for _ in 0..container_mix_len {
            for _ in 0..3 {
                let _ = VarInt::read(&mut cursor)?;
            }
        }
        let container_end = cursor.position() as usize;
        let container_mixes_raw = &tail[container_start..container_end];

        Ok(Self {
            shaped,
            shapeless,
            multi_section,
            user_data_shapeless,
            user_data_raw,
            smithing_transform,
            transform_raw,
            smithing_trim,
            trim_raw,
            potion_mixes_raw,
            container_mixes_raw,
        })
    }
}

fn static_crafting_sections() -> Option<&'static StaticCraftingSections> {
    static SECTIONS: OnceLock<Option<StaticCraftingSections>> = OnceLock::new();
    SECTIONS
        .get_or_init(|| StaticCraftingSections::parse().ok())
        .as_ref()
}

/// Resolves the Java recipe ID and primary output count of a static shapeless/stonecutter
/// recipe by its network ID.
#[must_use]
pub fn static_stonecutter_recipe_info(network_id: u32) -> Option<(&'static str, u8)> {
    let sections = static_crafting_sections()?;
    let idx = sections
        .shapeless
        .binary_search_by_key(&network_id, |entry| entry.network_id)
        .ok()?;
    let entry = &sections.shapeless[idx];
    Some((entry.id, entry.first_output_count))
}

/// Resolves the Java recipe ID of a static shapeless/stonecutter recipe by its network ID.
#[must_use]
pub fn static_stonecutter_recipe_id(network_id: u32) -> Option<&'static str> {
    static_stonecutter_recipe_info(network_id).map(|(id, _)| id)
}

// Generated entries are already encoded. They share one length prefix with plugin entries.
struct RecipeSection<T> {
    vanilla_count: u32,
    vanilla: Vec<&'static [u8]>,
    dynamic: Vec<T>,
}

impl<T> RecipeSection<T> {
    const fn dynamic(dynamic: Vec<T>) -> Self {
        Self {
            vanilla_count: 0,
            vanilla: Vec::new(),
            dynamic,
        }
    }

    fn prepend(&mut self, count: u32, raw: &'static [u8]) {
        self.vanilla_count = count;
        self.vanilla.push(raw);
    }

    fn prepend_enabled(&mut self, entries: &[StaticNamedEntry], disabled: &dyn Fn(&str) -> bool) {
        self.vanilla = entries
            .iter()
            .filter(|entry| !disabled(entry.id))
            .map(|entry| entry.raw)
            .collect();
        self.vanilla_count = self.vanilla.len() as u32;
    }
}

impl<T: PacketWrite> PacketWrite for RecipeSection<T> {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.vanilla_count + self.dynamic.len() as u32).write(writer)?;
        for bytes in &self.vanilla {
            writer.write_all(bytes)?;
        }
        self.dynamic.write(writer)
    }
}

/// Sent by the server to send all crafting and smelting recipes available in the world.
#[derive(PacketWrite)]
#[packet(52)]
pub struct CCraftingData {
    shaped: RecipeSection<BedrockShapedRecipe>,
    shapeless: RecipeSection<BedrockShapelessRecipe>,
    multi: RecipeSection<u8>,
    user_data_shapeless: RecipeSection<BedrockShapelessRecipe>,
    shapeless_chemistry: VarUInt,
    shaped_chemistry: VarUInt,
    smithing_transform: RecipeSection<BedrockSmithingTransformRecipe>,
    smithing_trim: RecipeSection<BedrockSmithingTrimRecipe>,
    potion_mixes: RecipeSection<BedrockPotionMix>,
    container_mixes: RecipeSection<BedrockContainerMix>,
    material_reducers: VarUInt,
    clean_recipes: bool,
}

impl CCraftingData {
    #[must_use]
    pub fn dynamic_only(recipes: BedrockDynamicRecipes, clean_recipes: bool) -> Self {
        Self {
            shaped: RecipeSection::dynamic(recipes.shaped),
            shapeless: RecipeSection::dynamic(recipes.shapeless),
            multi: RecipeSection::dynamic(Vec::new()),
            user_data_shapeless: RecipeSection::dynamic(Vec::new()),
            shapeless_chemistry: VarUInt(0),
            shaped_chemistry: VarUInt(0),
            smithing_transform: RecipeSection::dynamic(recipes.smithing_transform),
            smithing_trim: RecipeSection::dynamic(recipes.smithing_trim),
            potion_mixes: RecipeSection::dynamic(recipes.potion_mixes),
            container_mixes: RecipeSection::dynamic(recipes.container_mixes),
            material_reducers: VarUInt(0),
            clean_recipes,
        }
    }

    pub fn with_vanilla(
        recipes: BedrockDynamicRecipes,
        disabled: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<Self, Error> {
        use pumpkin_data::bedrock_recipe as vanilla;

        let sections = static_crafting_sections().ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidData,
                "failed to index static bedrock crafting data",
            )
        })?;
        let mut packet = Self::dynamic_only(recipes, true);
        if let Some(disabled) = disabled {
            packet.shaped.prepend_enabled(&sections.shaped, disabled);
            packet
                .shapeless
                .prepend_enabled(&sections.shapeless, disabled);
            packet
                .user_data_shapeless
                .prepend_enabled(&sections.user_data_shapeless, disabled);
            packet
                .smithing_transform
                .prepend_enabled(&sections.smithing_transform, disabled);
            packet
                .smithing_trim
                .prepend_enabled(&sections.smithing_trim, disabled);
        } else {
            packet
                .shaped
                .prepend(vanilla::SHAPED_COUNT, vanilla::SHAPED_RECIPES);
            packet
                .shapeless
                .prepend(vanilla::SHAPELESS_COUNT, vanilla::SHAPELESS_RECIPES);
            packet
                .user_data_shapeless
                .prepend(vanilla::USER_DATA_SHAPELESS_COUNT, sections.user_data_raw);
            packet
                .smithing_transform
                .prepend(vanilla::SMITHING_TRANSFORM_COUNT, sections.transform_raw);
            packet
                .smithing_trim
                .prepend(vanilla::SMITHING_TRIM_COUNT, sections.trim_raw);
        }
        packet
            .multi
            .prepend(vanilla::MULTI_COUNT, sections.multi_section);
        packet
            .potion_mixes
            .prepend(vanilla::POTION_MIX_COUNT, sections.potion_mixes_raw);
        packet
            .container_mixes
            .prepend(vanilla::CONTAINER_MIX_COUNT, sections.container_mixes_raw);
        Ok(packet)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use uuid::Uuid;

    use crate::{
        bedrock::network_item::NetworkItemDescriptor,
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::{PacketRead, PacketWrite},
    };

    use super::{
        BedrockDynamicRecipes, BedrockShapedRecipe, BedrockShapelessRecipe, CCraftingData,
        ItemDescriptorCount, RecipeUnlockRequirement,
    };

    fn read_str(cursor: &mut Cursor<&[u8]>) -> String {
        let len = VarUInt::read(cursor).unwrap().0 as usize;
        let mut buf = vec![0u8; len];
        cursor.read_exact(&mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn read_bedrock_uuid(cursor: &mut Cursor<&[u8]>) -> Uuid {
        let mut msb = [0u8; 8];
        let mut lsb = [0u8; 8];
        cursor.read_exact(&mut msb).unwrap();
        cursor.read_exact(&mut lsb).unwrap();
        Uuid::from_u64_pair(u64::from_le_bytes(msb), u64::from_le_bytes(lsb))
    }

    fn read_ingredient(cursor: &mut Cursor<&[u8]>) {
        let internal_type = VarUInt::read(cursor).unwrap().0;
        match internal_type {
            0 => {
                let aux = VarInt::read(cursor).unwrap().0;
                assert_eq!(aux, 32767);
            }
            1 => {
                let deferred_kind = read_str(cursor);
                let _name_or_tag = read_str(cursor);
                let _aux = VarInt::read(cursor).unwrap().0;
                assert!(deferred_kind == "name" || deferred_kind == "item_tag");
            }
            other => panic!("unexpected ingredient type {other}"),
        }
        let _stack_size = VarInt::read(cursor).unwrap().0;
    }

    fn read_item_instance(cursor: &mut Cursor<&[u8]>) {
        let id = VarInt::read(cursor).unwrap().0;
        if id == 0 {
            return;
        }
        let _count = u16::read(cursor).unwrap();
        let _aux = VarUInt::read(cursor).unwrap().0;
        let _block_runtime_id = VarInt::read(cursor).unwrap().0;
        let user_data_len = VarUInt::read(cursor).unwrap().0 as usize;
        let mut user_data = vec![0u8; user_data_len];
        cursor.read_exact(&mut user_data).unwrap();
        assert!(user_data.len() >= 10);
        let marker = i16::from_le_bytes([user_data[0], user_data[1]]);
        assert!(marker == 0 || (marker == -1 && user_data[2] == 1 && user_data[3] == 0x0a));
    }

    fn read_unlock_requirement(cursor: &mut Cursor<&[u8]>) {
        let has_req = bool::read(cursor).unwrap();
        assert!(has_req);
        let context = VarInt::read(cursor).unwrap().0;
        assert_eq!(context, 1);
        let has_ingredients = bool::read(cursor).unwrap();
        assert!(!has_ingredients);
    }

    fn read_shapeless(cursor: &mut Cursor<&[u8]>) -> u32 {
        let _id = read_str(cursor);
        let in_len = VarUInt::read(cursor).unwrap().0;
        for _ in 0..in_len {
            read_ingredient(cursor);
        }
        let out_len = VarUInt::read(cursor).unwrap().0;
        for _ in 0..out_len {
            read_item_instance(cursor);
        }
        let _uuid = read_bedrock_uuid(cursor);
        let _block = read_str(cursor);
        let _priority = VarInt::read(cursor).unwrap().0;
        read_unlock_requirement(cursor);
        VarUInt::read(cursor).unwrap().0
    }

    fn read_shaped(cursor: &mut Cursor<&[u8]>) -> u32 {
        let _id = read_str(cursor);
        let width = VarInt::read(cursor).unwrap().0;
        let height = VarInt::read(cursor).unwrap().0;
        let in_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(in_len as i32, width * height);
        for _ in 0..in_len {
            read_ingredient(cursor);
        }
        let out_len = VarUInt::read(cursor).unwrap().0;
        for _ in 0..out_len {
            read_item_instance(cursor);
        }
        let _uuid = read_bedrock_uuid(cursor);
        let _block = read_str(cursor);
        let _priority = VarInt::read(cursor).unwrap().0;
        let _assume_symmetry = bool::read(cursor).unwrap();
        read_unlock_requirement(cursor);
        VarUInt::read(cursor).unwrap().0
    }

    #[test]
    fn item_tag_descriptor_uses_bedrock_recipe_wire_format() {
        let mut encoded = Vec::new();
        ItemDescriptorCount::tag("minecraft:planks".to_string())
            .write(&mut encoded)
            .unwrap();

        let mut expected = vec![1, 8];
        expected.extend_from_slice(b"item_tag");
        expected.push(16);
        expected.extend_from_slice(b"minecraft:planks");
        expected.extend_from_slice(&[0xfe, 0xff, 0x03, 0x02]);
        assert_eq!(encoded, expected);
    }

    fn sample_dynamic_recipes(dynamic_net_id: u32) -> BedrockDynamicRecipes {
        let output_item = |stack_size| NetworkItemDescriptor {
            id: VarInt(323),
            stack_size,
            aux_value: VarUInt(0),
            block_runtime_id: VarInt(0),
            nbt_data: pumpkin_nbt::Nbt::default(),
            place_on_blocks: Vec::new(),
            destroy_blocks: Vec::new(),
            shield_blocking_tick: 0,
        };
        BedrockDynamicRecipes {
            shaped: vec![BedrockShapedRecipe {
                recipe_id: "pumpkin:test_shaped".to_string(),
                width: VarInt(1),
                height: VarInt(1),
                input: vec![ItemDescriptorCount::tag("minecraft:planks".to_string())],
                output: vec![output_item(2).into()],
                uuid: [0, 1],
                block: "crafting_table".to_string(),
                priority: VarInt(1),
                assume_symmetry: true,
                unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS),
                recipe_network_id: VarUInt(dynamic_net_id),
            }],
            shapeless: vec![BedrockShapelessRecipe {
                recipe_id: "pumpkin:test_shapeless".to_string(),
                input: vec![ItemDescriptorCount::item("minecraft:stick".to_string(), 0)],
                output: vec![output_item(1).into()],
                uuid: [0, 2],
                block: "crafting_table".to_string(),
                priority: VarInt(1),
                unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS),
                recipe_network_id: VarUInt(dynamic_net_id + 1),
            }],
            ..Default::default()
        }
    }

    fn assert_tail_sections(cursor: &mut Cursor<&[u8]>, expected_next_net_id: u32) {
        let multi_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(multi_len, pumpkin_data::bedrock_recipe::MULTI_COUNT);
        let mut multi_uuids = Vec::new();
        for _ in 0..multi_len {
            multi_uuids.push(read_bedrock_uuid(cursor));
            let _net_id = VarUInt::read(cursor).unwrap().0;
        }
        assert!(
            multi_uuids.contains(&Uuid::parse_str("442d85ed-8272-4543-a6f1-418f90ded05d").unwrap())
        );

        let user_data_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            user_data_len,
            pumpkin_data::bedrock_recipe::USER_DATA_SHAPELESS_COUNT
        );
        for _ in 0..user_data_len {
            let _ = read_shapeless(cursor);
        }

        assert_eq!(VarUInt::read(cursor).unwrap().0, 0); // shapeless_chemistry
        assert_eq!(VarUInt::read(cursor).unwrap().0, 0); // shaped_chemistry

        let smithing_transform_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            smithing_transform_len,
            pumpkin_data::bedrock_recipe::SMITHING_TRANSFORM_COUNT
        );
        for _ in 0..smithing_transform_len {
            let _id = read_str(cursor);
            read_ingredient(cursor);
            read_ingredient(cursor);
            read_ingredient(cursor);
            read_item_instance(cursor);
            assert_eq!(read_str(cursor), "smithing_table");
            let _net_id = VarUInt::read(cursor).unwrap().0;
        }

        let smithing_trim_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            smithing_trim_len,
            pumpkin_data::bedrock_recipe::SMITHING_TRIM_COUNT
        );
        let mut max_static_net_id = 0;
        for _ in 0..smithing_trim_len {
            let _id = read_str(cursor);
            read_ingredient(cursor);
            read_ingredient(cursor);
            read_ingredient(cursor);
            assert_eq!(read_str(cursor), "smithing_table");
            max_static_net_id = VarUInt::read(cursor).unwrap().0;
        }
        assert_eq!(max_static_net_id + 1, expected_next_net_id);

        let potion_mix_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            potion_mix_len,
            pumpkin_data::bedrock_recipe::POTION_MIX_COUNT
        );
        for _ in 0..(potion_mix_len * 6) {
            let _ = VarInt::read(cursor).unwrap().0;
        }

        let container_mix_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            container_mix_len,
            pumpkin_data::bedrock_recipe::CONTAINER_MIX_COUNT
        );
        for _ in 0..(container_mix_len * 3) {
            let _ = VarInt::read(cursor).unwrap().0;
        }

        assert_eq!(VarUInt::read(cursor).unwrap().0, 0); // material_reducers
    }

    #[test]
    fn full_bedrock_crafting_data_wire_payload_decodes_cleanly() {
        let dynamic_net_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let packet =
            CCraftingData::with_vanilla(sample_dynamic_recipes(dynamic_net_id), None).unwrap();
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        let mut cursor = Cursor::new(encoded.as_slice());

        let shaped_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(shaped_len, pumpkin_data::bedrock_recipe::SHAPED_COUNT + 1);
        let mut last_shaped_id = 0;
        for _ in 0..shaped_len {
            last_shaped_id = read_shaped(&mut cursor);
        }
        assert_eq!(last_shaped_id, dynamic_net_id);

        let shapeless_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(
            shapeless_len,
            pumpkin_data::bedrock_recipe::SHAPELESS_COUNT + 1
        );
        let mut last_shapeless_id = 0;
        for _ in 0..shapeless_len {
            last_shapeless_id = read_shapeless(&mut cursor);
        }
        assert_eq!(last_shapeless_id, dynamic_net_id + 1);

        assert_eq!(
            &encoded[cursor.position() as usize..encoded.len() - 1],
            pumpkin_data::bedrock_recipe::TAIL_SECTIONS.as_slice()
        );
        assert_tail_sections(&mut cursor, dynamic_net_id);
        assert!(bool::read(&mut cursor).unwrap());
        assert_eq!(cursor.position() as usize, encoded.len());
    }

    fn sample_dynamic_bundle(base_id: u32) -> super::BedrockDynamicRecipes {
        let output_item = NetworkItemDescriptor {
            id: VarInt(323),
            stack_size: 1,
            aux_value: VarUInt(0),
            block_runtime_id: VarInt(0),
            nbt_data: pumpkin_nbt::Nbt::default(),
            place_on_blocks: Vec::new(),
            destroy_blocks: Vec::new(),
            shield_blocking_tick: 0,
        };
        super::BedrockDynamicRecipes {
            shaped: vec![BedrockShapedRecipe {
                recipe_id: "pumpkin:dyn_shaped".to_string(),
                width: VarInt(1),
                height: VarInt(1),
                input: vec![ItemDescriptorCount::item("minecraft:stick".to_string(), 0)],
                output: vec![output_item.clone().into()],
                uuid: [0, 10],
                block: "crafting_table".to_string(),
                priority: VarInt(1),
                assume_symmetry: true,
                unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS),
                recipe_network_id: VarUInt(base_id),
            }],
            shapeless: vec![],
            smithing_transform: vec![super::BedrockSmithingTransformRecipe {
                recipe_id: "pumpkin:dyn_smithing_transform".to_string(),
                template: ItemDescriptorCount::item("minecraft:stick".to_string(), 0),
                base: ItemDescriptorCount::item("minecraft:diamond_sword".to_string(), 0),
                addition: ItemDescriptorCount::item("minecraft:diamond".to_string(), 0),
                output: output_item.into(),
                block: "smithing_table".to_string(),
                recipe_network_id: VarUInt(base_id + 1),
            }],
            smithing_trim: vec![super::BedrockSmithingTrimRecipe {
                recipe_id: "pumpkin:dyn_smithing_trim".to_string(),
                template: ItemDescriptorCount::item("minecraft:stick".to_string(), 0),
                base: ItemDescriptorCount::item("minecraft:diamond_chestplate".to_string(), 0),
                addition: ItemDescriptorCount::item("minecraft:diamond".to_string(), 0),
                block: "smithing_table".to_string(),
                recipe_network_id: VarUInt(base_id + 2),
            }],
            potion_mixes: vec![super::BedrockPotionMix {
                input_id: VarInt(425),
                input_meta: VarInt(0),
                reagent_id: VarInt(306),
                reagent_meta: VarInt(0),
                output_id: VarInt(425),
                output_meta: VarInt(4),
            }],
            container_mixes: vec![super::BedrockContainerMix {
                input_id: VarInt(425),
                reagent_id: VarInt(331),
                output_id: VarInt(561),
            }],
        }
    }

    #[test]
    fn filtered_crafting_data_masks_aliases_by_recipe_not_output() {
        let disabled = |id: &str| {
            matches!(
                id,
                "minecraft:stick"
                    | "minecraft:tripwire_hook"
                    | "minecraft:charcoal"
                    | "minecraft:white_wool_from_string"
                    | "minecraft:dye_black_carpet"
                    | "minecraft:copper_ingot"
            )
        };
        let packet =
            CCraftingData::with_vanilla(BedrockDynamicRecipes::default(), Some(&disabled)).unwrap();
        let ids: Vec<_> = packet
            .shaped
            .vanilla
            .iter()
            .map(|raw| read_str(&mut Cursor::new(*raw)))
            .collect();
        assert!(!ids.iter().any(|id| id.starts_with("minecraft:stick_from_")));
        assert!(
            !ids.iter()
                .any(|id| id.starts_with("minecraft:tripwire_hook_from_"))
        );
        assert!(
            !packet
                .shapeless
                .vanilla
                .iter()
                .any(|raw| read_str(&mut Cursor::new(*raw)) == "minecraft:furnace_log")
        );
        assert!(
            !ids.iter()
                .any(|id| id == "minecraft:black_carpet_from_white")
        );
        assert!(ids.iter().any(|id| id == "minecraft:black_carpet"));
        assert!(!ids.iter().any(|id| id == "minecraft:string_to_wool"));
        assert!(!ids.iter().any(|id| id == "minecraft:ingots_from_copper"));
        assert!(
            ids.iter()
                .any(|id| id == "minecraft:ingots_from_waxed_copper")
        );
    }

    #[test]
    fn filtered_crafting_data_omits_disabled_vanilla_and_appends_tail_sections() {
        let base_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let dynamic = sample_dynamic_bundle(base_id);
        let disabled = |id: &str| matches!(id, "minecraft:acacia_button" | "minecraft:cooked_beef");
        let packet = CCraftingData::with_vanilla(dynamic, Some(&disabled)).unwrap();
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        let mut cursor = Cursor::new(encoded.as_slice());
        let shaped_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(shaped_len, pumpkin_data::bedrock_recipe::SHAPED_COUNT);
        for _ in 0..shaped_len {
            let _ = read_shaped(&mut cursor);
        }
        let shapeless_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(
            shapeless_len,
            pumpkin_data::bedrock_recipe::SHAPELESS_COUNT - 1
        );
        for _ in 0..shapeless_len {
            let _ = read_shapeless(&mut cursor);
        }
        let multi_len = VarUInt::read(&mut cursor).unwrap().0;
        for _ in 0..multi_len {
            let _ = read_bedrock_uuid(&mut cursor);
            let _ = VarUInt::read(&mut cursor).unwrap().0;
        }
        let user_data_len = VarUInt::read(&mut cursor).unwrap().0;
        for _ in 0..user_data_len {
            let _ = read_shapeless(&mut cursor);
        }
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0);
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0);
        let st_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(
            st_len,
            pumpkin_data::bedrock_recipe::SMITHING_TRANSFORM_COUNT + 1
        );
        for _ in 0..st_len {
            let _ = read_str(&mut cursor);
            read_ingredient(&mut cursor);
            read_ingredient(&mut cursor);
            read_ingredient(&mut cursor);
            read_item_instance(&mut cursor);
            assert_eq!(read_str(&mut cursor), "smithing_table");
            let _ = VarUInt::read(&mut cursor).unwrap().0;
        }
        let trim_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(
            trim_len,
            pumpkin_data::bedrock_recipe::SMITHING_TRIM_COUNT + 1
        );
        for _ in 0..trim_len {
            let _ = read_str(&mut cursor);
            read_ingredient(&mut cursor);
            read_ingredient(&mut cursor);
            read_ingredient(&mut cursor);
            assert_eq!(read_str(&mut cursor), "smithing_table");
            let _ = VarUInt::read(&mut cursor).unwrap().0;
        }
        let potion_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(
            potion_len,
            pumpkin_data::bedrock_recipe::POTION_MIX_COUNT + 1
        );
        for _ in 0..(potion_len * 6) {
            let _ = VarInt::read(&mut cursor).unwrap().0;
        }
        let container_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(
            container_len,
            pumpkin_data::bedrock_recipe::CONTAINER_MIX_COUNT + 1
        );
        for _ in 0..(container_len * 3) {
            let _ = VarInt::read(&mut cursor).unwrap().0;
        }
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0);
        assert!(bool::read(&mut cursor).unwrap());
        assert_eq!(cursor.position() as usize, encoded.len());
    }

    #[test]
    fn filtered_crafting_data_clears_all_vanilla_recipes() {
        let base_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let dynamic = sample_dynamic_bundle(base_id);
        let cleared = CCraftingData::dynamic_only(dynamic, true);
        let mut cleared_bytes = Vec::new();
        cleared.write(&mut cleared_bytes).unwrap();
        let mut cursor = Cursor::new(cleared_bytes.as_slice());
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 1); // shaped
        assert_eq!(read_shaped(&mut cursor), base_id);
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0); // shapeless
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0); // multi
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0); // user_data
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0); // shapeless_chem
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0); // shaped_chem
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 1); // smithing_transform
        let _ = read_str(&mut cursor);
        read_ingredient(&mut cursor);
        read_ingredient(&mut cursor);
        read_ingredient(&mut cursor);
        read_item_instance(&mut cursor);
        assert_eq!(read_str(&mut cursor), "smithing_table");
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, base_id + 1);
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 1); // smithing_trim
        let _ = read_str(&mut cursor);
        read_ingredient(&mut cursor);
        read_ingredient(&mut cursor);
        read_ingredient(&mut cursor);
        assert_eq!(read_str(&mut cursor), "smithing_table");
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, base_id + 2);
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 1); // potion_mixes
        for _ in 0..6 {
            let _ = VarInt::read(&mut cursor).unwrap().0;
        }
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 1); // container_mixes
        for _ in 0..3 {
            let _ = VarInt::read(&mut cursor).unwrap().0;
        }
        assert_eq!(VarUInt::read(&mut cursor).unwrap().0, 0); // material_reducers
        assert!(bool::read(&mut cursor).unwrap());
        assert_eq!(cursor.position() as usize, cleared_bytes.len());
    }
}
