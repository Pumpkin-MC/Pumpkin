use crate::{
    bedrock::network_item::NetworkItemDescriptor,
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};
use pumpkin_macros::packet;
use std::{
    io::{Cursor, Error, ErrorKind, Write},
    sync::OnceLock,
};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeItemDescriptor {
    Empty,
    Item {
        identifier: String,
        metadata_value: i32,
    },
    Tag(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemDescriptorCount {
    pub descriptor: RecipeItemDescriptor,
    pub count: i32,
}

impl ItemDescriptorCount {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            descriptor: RecipeItemDescriptor::Empty,
            count: 0,
        }
    }

    #[must_use]
    pub const fn item(identifier: String, metadata_value: i32) -> Self {
        Self {
            descriptor: RecipeItemDescriptor::Item {
                identifier,
                metadata_value,
            },
            count: 1,
        }
    }

    #[must_use]
    pub const fn tag(identifier: String) -> Self {
        Self {
            descriptor: RecipeItemDescriptor::Tag(identifier),
            count: 1,
        }
    }
}

impl PacketWrite for ItemDescriptorCount {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match &self.descriptor {
            RecipeItemDescriptor::Empty => {
                VarUInt(0).write(writer)?;
                VarInt(32767).write(writer)?;
            }
            RecipeItemDescriptor::Item {
                identifier,
                metadata_value,
            } => {
                VarUInt(1).write(writer)?;
                "name".write(writer)?;
                identifier.write(writer)?;
                VarInt(*metadata_value).write(writer)?;
            }
            RecipeItemDescriptor::Tag(identifier) => {
                VarUInt(1).write(writer)?;
                "item_tag".write(writer)?;
                identifier.write(writer)?;
                VarInt(32767).write(writer)?;
            }
        }
        VarInt(self.count).write(writer)?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct RecipeUnlockRequirement {
    pub context: i32,
}

impl PacketWrite for RecipeUnlockRequirement {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarInt(self.context).write(writer)?;
        // Context NONE carries an optional ingredient list; Pumpkin currently
        // sends ALWAYS for its generated recipes.
        false.write(writer)
    }
}

#[derive(Clone, Debug)]
pub struct BedrockShapelessRecipe {
    pub recipe_id: String,
    pub input: Vec<ItemDescriptorCount>,
    pub output: Vec<NetworkItemDescriptor>,
    pub uuid: Uuid,
    pub block: String,
    pub priority: VarInt,
    pub unlock_requirement: RecipeUnlockRequirement,
    pub recipe_network_id: VarUInt,
}

fn write_bedrock_uuid<W: Write>(uuid: Uuid, writer: &mut W) -> Result<(), Error> {
    let (msb, lsb) = uuid.as_u64_pair();
    writer.write_all(&msb.to_le_bytes())?;
    writer.write_all(&lsb.to_le_bytes())
}

impl PacketWrite for BedrockShapelessRecipe {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;

        // input slice with VarUInt length prefix
        VarUInt(self.input.len() as u32).write(writer)?;
        for item in &self.input {
            item.write(writer)?;
        }

        // output slice with VarUInt length prefix
        VarUInt(self.output.len() as u32).write(writer)?;
        for item in &self.output {
            item.write_item_instance(writer)?;
        }

        // uuid
        write_bedrock_uuid(self.uuid, writer)?;

        // block
        self.block.write(writer)?;

        // priority
        self.priority.write(writer)?;

        true.write(writer)?;
        self.unlock_requirement.write(writer)?;

        // recipe_network_id
        self.recipe_network_id.write(writer)?;

        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct BedrockShapedRecipe {
    pub recipe_id: String,
    pub width: VarInt,
    pub height: VarInt,
    pub input: Vec<ItemDescriptorCount>,
    pub output: Vec<NetworkItemDescriptor>,
    pub uuid: Uuid,
    pub block: String,
    pub priority: VarInt,
    pub assume_symmetry: bool,
    pub unlock_requirement: RecipeUnlockRequirement,
    pub recipe_network_id: VarUInt,
}

impl PacketWrite for BedrockShapedRecipe {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        self.width.write(writer)?;
        self.height.write(writer)?;

        VarUInt(self.input.len() as u32).write(writer)?;
        for item in &self.input {
            item.write(writer)?;
        }

        // output slice with VarUInt length prefix
        VarUInt(self.output.len() as u32).write(writer)?;
        for item in &self.output {
            item.write_item_instance(writer)?;
        }

        // uuid
        write_bedrock_uuid(self.uuid, writer)?;

        // block
        self.block.write(writer)?;

        // priority
        self.priority.write(writer)?;

        // assume_symmetry
        self.assume_symmetry.write(writer)?;

        true.write(writer)?;
        self.unlock_requirement.write(writer)?;

        // recipe_network_id
        self.recipe_network_id.write(writer)?;

        Ok(())
    }
}

#[derive(Clone, Debug)]
pub enum BedrockRecipe {
    Shapeless(BedrockShapelessRecipe),
    Shaped(BedrockShapedRecipe),
}

impl PacketWrite for BedrockRecipe {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match self {
            Self::Shapeless(recipe) => {
                VarInt(0).write(writer)?; // type 0: Shapeless
                recipe.write(writer)?;
            }
            Self::Shaped(recipe) => {
                VarInt(1).write(writer)?; // type 1: Shaped
                recipe.write(writer)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct BedrockSmithingTransformRecipe {
    pub recipe_id: String,
    pub template: ItemDescriptorCount,
    pub base: ItemDescriptorCount,
    pub addition: ItemDescriptorCount,
    pub output: NetworkItemDescriptor,
    pub block: String,
    pub recipe_network_id: VarUInt,
}

impl PacketWrite for BedrockSmithingTransformRecipe {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        self.template.write(writer)?;
        self.base.write(writer)?;
        self.addition.write(writer)?;
        self.output.write_item_instance(writer)?;
        self.block.write(writer)?;
        self.recipe_network_id.write(writer)
    }
}

#[derive(Clone, Debug)]
pub struct BedrockSmithingTrimRecipe {
    pub recipe_id: String,
    pub template: ItemDescriptorCount,
    pub base: ItemDescriptorCount,
    pub addition: ItemDescriptorCount,
    pub block: String,
    pub recipe_network_id: VarUInt,
}

impl PacketWrite for BedrockSmithingTrimRecipe {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        self.template.write(writer)?;
        self.base.write(writer)?;
        self.addition.write(writer)?;
        self.block.write(writer)?;
        self.recipe_network_id.write(writer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BedrockPotionMix {
    pub input_id: VarInt,
    pub input_meta: VarInt,
    pub reagent_id: VarInt,
    pub reagent_meta: VarInt,
    pub output_id: VarInt,
    pub output_meta: VarInt,
}

impl PacketWrite for BedrockPotionMix {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.input_id.write(writer)?;
        self.input_meta.write(writer)?;
        self.reagent_id.write(writer)?;
        self.reagent_meta.write(writer)?;
        self.output_id.write(writer)?;
        self.output_meta.write(writer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BedrockContainerMix {
    pub input_id: VarInt,
    pub reagent_id: VarInt,
    pub output_id: VarInt,
}

impl PacketWrite for BedrockContainerMix {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.input_id.write(writer)?;
        self.reagent_id.write(writer)?;
        self.output_id.write(writer)
    }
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

impl BedrockDynamicRecipes {
    #[must_use]
    pub const fn has_tail_entries(&self) -> bool {
        !self.smithing_transform.is_empty()
            || !self.smithing_trim.is_empty()
            || !self.potion_mixes.is_empty()
            || !self.container_mixes.is_empty()
    }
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
    smithing_transform: Vec<StaticNamedEntry>,
    smithing_trim: Vec<StaticNamedEntry>,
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

fn skip_ingredient(bytes: &'static [u8], cursor: &mut Cursor<&'static [u8]>) -> Result<(), Error> {
    let internal_type = VarUInt::read(cursor)?.0;
    match internal_type {
        0 => {
            let _ = VarInt::read(cursor)?;
        }
        1 => {
            let _ = read_static_str(bytes, cursor)?;
            let _ = read_static_str(bytes, cursor)?;
            let _ = VarInt::read(cursor)?;
        }
        _ => {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "unexpected static bedrock ingredient type",
            ));
        }
    }
    let _ = VarInt::read(cursor)?;
    Ok(())
}

fn skip_item_instance(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<Option<u8>, Error> {
    let id = VarInt::read(cursor)?.0;
    if id == 0 {
        return Ok(None);
    }
    let stack_size = u16::read(cursor)?;
    let _ = VarUInt::read(cursor)?;
    let _ = VarInt::read(cursor)?;
    let user_data_len = VarUInt::read(cursor)?.0 as usize;
    let _ = advance_cursor(bytes, cursor, user_data_len)?;
    Ok(u8::try_from(stack_size).ok())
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
                skip_ingredient(bytes, cursor)?;
            }
        }
    }
    Ok(())
}

fn parse_shaped_entry(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<StaticNamedEntry, Error> {
    let start = cursor.position() as usize;
    let id = read_static_str(bytes, cursor)?;
    let _ = VarInt::read(cursor)?;
    let _ = VarInt::read(cursor)?;
    let in_len = VarUInt::read(cursor)?.0;
    for _ in 0..in_len {
        skip_ingredient(bytes, cursor)?;
    }
    let out_len = VarUInt::read(cursor)?.0;
    let mut first_output_count = 0u8;
    for i in 0..out_len {
        let count = skip_item_instance(bytes, cursor)?;
        if i == 0 {
            first_output_count = count.unwrap_or(0);
        }
    }
    let _ = advance_cursor(bytes, cursor, 16)?;
    let _ = read_static_str(bytes, cursor)?;
    let _ = VarInt::read(cursor)?;
    let _ = bool::read(cursor)?;
    skip_unlock_requirement(bytes, cursor)?;
    let network_id = VarUInt::read(cursor)?.0;
    let end = cursor.position() as usize;
    Ok(StaticNamedEntry {
        id,
        network_id,
        first_output_count,
        raw: &bytes[start..end],
    })
}

fn parse_shapeless_entry(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<StaticNamedEntry, Error> {
    let start = cursor.position() as usize;
    let id = read_static_str(bytes, cursor)?;
    let in_len = VarUInt::read(cursor)?.0;
    for _ in 0..in_len {
        skip_ingredient(bytes, cursor)?;
    }
    let out_len = VarUInt::read(cursor)?.0;
    let mut first_output_count = 0u8;
    for i in 0..out_len {
        let count = skip_item_instance(bytes, cursor)?;
        if i == 0 {
            first_output_count = count.unwrap_or(0);
        }
    }
    let _ = advance_cursor(bytes, cursor, 16)?;
    let _ = read_static_str(bytes, cursor)?;
    let _ = VarInt::read(cursor)?;
    skip_unlock_requirement(bytes, cursor)?;
    let network_id = VarUInt::read(cursor)?.0;
    let end = cursor.position() as usize;
    Ok(StaticNamedEntry {
        id,
        network_id,
        first_output_count,
        raw: &bytes[start..end],
    })
}

fn parse_smithing_transform_entry(
    bytes: &'static [u8],
    cursor: &mut Cursor<&'static [u8]>,
) -> Result<StaticNamedEntry, Error> {
    let start = cursor.position() as usize;
    let id = read_static_str(bytes, cursor)?;
    skip_ingredient(bytes, cursor)?;
    skip_ingredient(bytes, cursor)?;
    skip_ingredient(bytes, cursor)?;
    let first_output_count = skip_item_instance(bytes, cursor)?.unwrap_or(0);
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
    skip_ingredient(bytes, cursor)?;
    skip_ingredient(bytes, cursor)?;
    skip_ingredient(bytes, cursor)?;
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
        let shaped_bytes: &'static [u8] = pumpkin_data::bedrock_recipe::SHAPED_RECIPES;
        let mut cursor = Cursor::new(shaped_bytes);
        let mut shaped = Vec::with_capacity(pumpkin_data::bedrock_recipe::SHAPED_COUNT as usize);
        for _ in 0..pumpkin_data::bedrock_recipe::SHAPED_COUNT {
            shaped.push(parse_shaped_entry(shaped_bytes, &mut cursor)?);
        }

        let shapeless_bytes: &'static [u8] = pumpkin_data::bedrock_recipe::SHAPELESS_RECIPES;
        let mut cursor = Cursor::new(shapeless_bytes);
        let mut shapeless =
            Vec::with_capacity(pumpkin_data::bedrock_recipe::SHAPELESS_COUNT as usize);
        for _ in 0..pumpkin_data::bedrock_recipe::SHAPELESS_COUNT {
            shapeless.push(parse_shapeless_entry(shapeless_bytes, &mut cursor)?);
        }

        let tail: &'static [u8] = pumpkin_data::bedrock_recipe::TAIL_SECTIONS;
        let mut cursor = Cursor::new(tail);

        // [2] multi_recipes (include count prefix in slice)
        let multi_start = cursor.position() as usize;
        let multi_len = VarUInt::read(&mut cursor)?.0;
        for _ in 0..multi_len {
            let _ = advance_cursor(tail, &mut cursor, 16)?;
            let _ = VarUInt::read(&mut cursor)?;
        }
        let multi_end = cursor.position() as usize;
        let multi_section = &tail[multi_start..multi_end];

        // [3] user_data_shapeless_recipes
        let user_data_len = VarUInt::read(&mut cursor)?.0;
        let mut user_data_shapeless = Vec::with_capacity(user_data_len as usize);
        for _ in 0..user_data_len {
            user_data_shapeless.push(parse_shapeless_entry(tail, &mut cursor)?);
        }

        // [4] shapeless_chemistry_recipes + [5] shaped_chemistry_recipes (both empty in static data)
        if VarUInt::read(&mut cursor)?.0 != 0 || VarUInt::read(&mut cursor)?.0 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unexpected chemistry recipes in static Bedrock crafting data",
            ));
        }

        // [6] smithing_transform_recipes
        let smithing_transform_len = VarUInt::read(&mut cursor)?.0;
        let mut smithing_transform = Vec::with_capacity(smithing_transform_len as usize);
        for _ in 0..smithing_transform_len {
            smithing_transform.push(parse_smithing_transform_entry(tail, &mut cursor)?);
        }

        // [7] smithing_trim_recipes
        let smithing_trim_len = VarUInt::read(&mut cursor)?.0;
        let mut smithing_trim = Vec::with_capacity(smithing_trim_len as usize);
        for _ in 0..smithing_trim_len {
            smithing_trim.push(parse_smithing_trim_entry(tail, &mut cursor)?);
        }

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
            smithing_transform,
            smithing_trim,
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

/// Resolves the Bedrock recipe ID and primary output count of a static shapeless/stonecutter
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

/// Resolves the Bedrock recipe ID of a static shapeless/stonecutter recipe by its network ID.
#[must_use]
pub fn static_stonecutter_recipe_id(network_id: u32) -> Option<&'static str> {
    static_stonecutter_recipe_info(network_id).map(|(id, _)| id)
}

/// Full-featured variant of [`CCraftingData`] (packet ID 52) supporting dynamic smithing and
/// brewing recipes as well as omitting disabled vanilla recipes.
pub struct CCraftingDataFiltered<'a> {
    pub dynamic: &'a BedrockDynamicRecipes,
    pub clean_recipes: bool,
    pub all_vanilla_disabled: bool,
    pub is_vanilla_disabled: Option<&'a (dyn Fn(&str) -> bool + Sync)>,
}

impl crate::Packet for CCraftingDataFiltered<'_> {
    const PACKET_ID: i32 = 52;
}

fn write_filtered_section<W: Write, T: PacketWrite>(
    writer: &mut W,
    static_entries: &[StaticNamedEntry],
    dynamic_entries: &[T],
    is_vanilla_disabled: Option<&(dyn Fn(&str) -> bool + Sync)>,
) -> Result<(), Error> {
    if let Some(is_disabled) = is_vanilla_disabled {
        let kept_static = static_entries
            .iter()
            .filter(|entry| !is_disabled(entry.id))
            .count();
        VarUInt((kept_static + dynamic_entries.len()) as u32).write(writer)?;
        for entry in static_entries {
            if !is_disabled(entry.id) {
                writer.write_all(entry.raw)?;
            }
        }
    } else {
        VarUInt((static_entries.len() + dynamic_entries.len()) as u32).write(writer)?;
        for entry in static_entries {
            writer.write_all(entry.raw)?;
        }
    }
    for entry in dynamic_entries {
        entry.write(writer)?;
    }
    Ok(())
}

fn write_dynamic_only<W: Write>(
    writer: &mut W,
    dynamic: &BedrockDynamicRecipes,
    clean_recipes: bool,
) -> Result<(), Error> {
    // [0] shaped
    VarUInt(dynamic.shaped.len() as u32).write(writer)?;
    for recipe in &dynamic.shaped {
        recipe.write(writer)?;
    }
    // [1] shapeless
    VarUInt(dynamic.shapeless.len() as u32).write(writer)?;
    for recipe in &dynamic.shapeless {
        recipe.write(writer)?;
    }
    // [2] multi, [3] user_data_shapeless, [4] shapeless_chem, [5] shaped_chem
    for _ in 0..4 {
        VarUInt(0).write(writer)?;
    }
    // [6] smithing_transform
    VarUInt(dynamic.smithing_transform.len() as u32).write(writer)?;
    for recipe in &dynamic.smithing_transform {
        recipe.write(writer)?;
    }
    // [7] smithing_trim
    VarUInt(dynamic.smithing_trim.len() as u32).write(writer)?;
    for recipe in &dynamic.smithing_trim {
        recipe.write(writer)?;
    }
    // [8] potion_mixes
    VarUInt(dynamic.potion_mixes.len() as u32).write(writer)?;
    for mix in &dynamic.potion_mixes {
        mix.write(writer)?;
    }
    // [9] container_mixes
    VarUInt(dynamic.container_mixes.len() as u32).write(writer)?;
    for mix in &dynamic.container_mixes {
        mix.write(writer)?;
    }
    // [10] material_reducers
    VarUInt(0).write(writer)?;
    clean_recipes.write(writer)
}

impl PacketWrite for CCraftingDataFiltered<'_> {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if !self.clean_recipes || self.all_vanilla_disabled {
            return write_dynamic_only(writer, self.dynamic, self.clean_recipes);
        }

        // Fast path: no vanilla filtering and no dynamic tail-section recipes.
        if self.is_vanilla_disabled.is_none() && !self.dynamic.has_tail_entries() {
            VarUInt(pumpkin_data::bedrock_recipe::SHAPED_COUNT + self.dynamic.shaped.len() as u32)
                .write(writer)?;
            writer.write_all(pumpkin_data::bedrock_recipe::SHAPED_RECIPES)?;
            for recipe in &self.dynamic.shaped {
                recipe.write(writer)?;
            }

            VarUInt(
                pumpkin_data::bedrock_recipe::SHAPELESS_COUNT + self.dynamic.shapeless.len() as u32,
            )
            .write(writer)?;
            writer.write_all(pumpkin_data::bedrock_recipe::SHAPELESS_RECIPES)?;
            for recipe in &self.dynamic.shapeless {
                recipe.write(writer)?;
            }

            writer.write_all(pumpkin_data::bedrock_recipe::TAIL_SECTIONS)?;
            return true.write(writer);
        }

        let sections = static_crafting_sections().ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidData,
                "failed to index static bedrock crafting data",
            )
        })?;

        // [0] shaped
        write_filtered_section(
            writer,
            &sections.shaped,
            &self.dynamic.shaped,
            self.is_vanilla_disabled,
        )?;
        // [1] shapeless
        write_filtered_section(
            writer,
            &sections.shapeless,
            &self.dynamic.shapeless,
            self.is_vanilla_disabled,
        )?;
        // [2] multi
        writer.write_all(sections.multi_section)?;
        // [3] user_data_shapeless
        write_filtered_section::<_, BedrockShapelessRecipe>(
            writer,
            &sections.user_data_shapeless,
            &[],
            self.is_vanilla_disabled,
        )?;
        // [4] shapeless_chemistry, [5] shaped_chemistry
        VarUInt(0).write(writer)?;
        VarUInt(0).write(writer)?;
        // [6] smithing_transform
        write_filtered_section(
            writer,
            &sections.smithing_transform,
            &self.dynamic.smithing_transform,
            self.is_vanilla_disabled,
        )?;
        // [7] smithing_trim
        write_filtered_section(
            writer,
            &sections.smithing_trim,
            &self.dynamic.smithing_trim,
            self.is_vanilla_disabled,
        )?;
        // [8] potion_mixes
        VarUInt(
            pumpkin_data::bedrock_recipe::POTION_MIX_COUNT + self.dynamic.potion_mixes.len() as u32,
        )
        .write(writer)?;
        writer.write_all(sections.potion_mixes_raw)?;
        for mix in &self.dynamic.potion_mixes {
            mix.write(writer)?;
        }
        // [9] container_mixes
        VarUInt(
            pumpkin_data::bedrock_recipe::CONTAINER_MIX_COUNT
                + self.dynamic.container_mixes.len() as u32,
        )
        .write(writer)?;
        writer.write_all(sections.container_mixes_raw)?;
        for mix in &self.dynamic.container_mixes {
            mix.write(writer)?;
        }
        // [10] material_reducers
        VarUInt(0).write(writer)?;

        true.write(writer)
    }
}

/// Sent by the server to send all crafting and smelting recipes available in the world.
#[packet(52)]
pub struct CCraftingData {
    /// Additional shaped and shapeless recipes (or incremental recipes when `clean_recipes` is false).
    pub recipes: Vec<BedrockRecipe>,
    /// Whether previous recipe entries should be cleared and replaced with the full static + dynamic set.
    pub clean_recipes: bool,
}

impl PacketWrite for CCraftingData {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let shaped = self
            .recipes
            .iter()
            .filter_map(|recipe| match recipe {
                BedrockRecipe::Shaped(recipe) => Some(recipe),
                BedrockRecipe::Shapeless(_) => None,
            })
            .collect::<Vec<_>>();
        let shapeless = self
            .recipes
            .iter()
            .filter_map(|recipe| match recipe {
                BedrockRecipe::Shapeless(recipe) => Some(recipe),
                BedrockRecipe::Shaped(_) => None,
            })
            .collect::<Vec<_>>();

        if self.clean_recipes {
            VarUInt(pumpkin_data::bedrock_recipe::SHAPED_COUNT + shaped.len() as u32)
                .write(writer)?;
            writer.write_all(pumpkin_data::bedrock_recipe::SHAPED_RECIPES)?;
            for recipe in shaped {
                recipe.write(writer)?;
            }

            VarUInt(pumpkin_data::bedrock_recipe::SHAPELESS_COUNT + shapeless.len() as u32)
                .write(writer)?;
            writer.write_all(pumpkin_data::bedrock_recipe::SHAPELESS_RECIPES)?;
            for recipe in shapeless {
                recipe.write(writer)?;
            }

            writer.write_all(pumpkin_data::bedrock_recipe::TAIL_SECTIONS)?;
        } else {
            VarUInt(shaped.len() as u32).write(writer)?;
            for recipe in shaped {
                recipe.write(writer)?;
            }

            VarUInt(shapeless.len() as u32).write(writer)?;
            for recipe in shapeless {
                recipe.write(writer)?;
            }

            // Multi, user, chemistry, smithing, potion, container and material arrays.
            for _ in 0..9 {
                VarUInt(0).write(writer)?;
            }
        }

        // clean_recipes
        self.clean_recipes.write(writer)?;

        Ok(())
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
        BedrockRecipe, BedrockShapedRecipe, BedrockShapelessRecipe, CCraftingData,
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

    fn sample_dynamic_recipes(dynamic_net_id: u32) -> Vec<BedrockRecipe> {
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
        vec![
            BedrockRecipe::Shaped(BedrockShapedRecipe {
                recipe_id: "pumpkin:test_shaped".to_string(),
                width: VarInt(1),
                height: VarInt(1),
                input: vec![ItemDescriptorCount::tag("minecraft:planks".to_string())],
                output: vec![output_item(2)],
                uuid: Uuid::from_u128(1),
                block: "crafting_table".to_string(),
                priority: VarInt(1),
                assume_symmetry: true,
                unlock_requirement: RecipeUnlockRequirement { context: 1 },
                recipe_network_id: VarUInt(dynamic_net_id),
            }),
            BedrockRecipe::Shapeless(BedrockShapelessRecipe {
                recipe_id: "pumpkin:test_shapeless".to_string(),
                input: vec![ItemDescriptorCount::item("minecraft:stick".to_string(), 0)],
                output: vec![output_item(1)],
                uuid: Uuid::from_u128(2),
                block: "crafting_table".to_string(),
                priority: VarInt(1),
                unlock_requirement: RecipeUnlockRequirement { context: 1 },
                recipe_network_id: VarUInt(dynamic_net_id + 1),
            }),
        ]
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
        let packet = CCraftingData {
            recipes: sample_dynamic_recipes(dynamic_net_id),
            clean_recipes: true,
        };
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
                output: vec![output_item.clone()],
                uuid: Uuid::from_u128(10),
                block: "crafting_table".to_string(),
                priority: VarInt(1),
                assume_symmetry: true,
                unlock_requirement: RecipeUnlockRequirement { context: 1 },
                recipe_network_id: VarUInt(base_id),
            }],
            shapeless: vec![],
            smithing_transform: vec![super::BedrockSmithingTransformRecipe {
                recipe_id: "pumpkin:dyn_smithing_transform".to_string(),
                template: ItemDescriptorCount::item("minecraft:stick".to_string(), 0),
                base: ItemDescriptorCount::item("minecraft:diamond_sword".to_string(), 0),
                addition: ItemDescriptorCount::item("minecraft:diamond".to_string(), 0),
                output: output_item,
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
    fn filtered_crafting_data_omits_disabled_vanilla_and_appends_tail_sections() {
        let base_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let dynamic = sample_dynamic_bundle(base_id);
        let disable_stick = |id: &str| id == "minecraft:stick";
        let packet = super::CCraftingDataFiltered {
            dynamic: &dynamic,
            clean_recipes: true,
            all_vanilla_disabled: false,
            is_vanilla_disabled: Some(&disable_stick),
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        let mut cursor = Cursor::new(encoded.as_slice());
        let shaped_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(shaped_len, pumpkin_data::bedrock_recipe::SHAPED_COUNT);
        for _ in 0..shaped_len {
            let _ = read_shaped(&mut cursor);
        }
        let shapeless_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(shapeless_len, pumpkin_data::bedrock_recipe::SHAPELESS_COUNT);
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
        let cleared = super::CCraftingDataFiltered {
            dynamic: &dynamic,
            clean_recipes: true,
            all_vanilla_disabled: true,
            is_vanilla_disabled: None,
        };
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
