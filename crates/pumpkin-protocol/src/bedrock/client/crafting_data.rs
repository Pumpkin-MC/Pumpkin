use crate::{
    bedrock::types::NetworkItemDescriptor,
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketWrite, write_list},
};
use pumpkin_data::bedrock_recipe::{self as vanilla, ItemDescriptor};
use pumpkin_macros::packet;
use std::{
    borrow::Borrow,
    io::{Error, Write},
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

const ANY_AUX_VALUE: i32 = 32767;

/// Writes an ingredient. `descriptor` is its kind and name, none for an empty slot.
fn write_ingredient<W: Write>(
    writer: &mut W,
    descriptor: Option<(&str, &str)>,
    aux_value: i32,
    count: i32,
) -> Result<(), Error> {
    write_list(writer, descriptor.as_slice())?;
    VarInt(aux_value).write(writer)?;
    VarInt(count).write(writer)
}

impl PacketWrite for ItemDescriptorCount {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let (descriptor, aux_value) = match &self.descriptor {
            RecipeItemDescriptor::Empty => (None, ANY_AUX_VALUE),
            RecipeItemDescriptor::Item {
                identifier,
                metadata_value,
            } => (Some(("name", identifier.as_str())), *metadata_value),
            RecipeItemDescriptor::Tag(identifier) => {
                (Some(("item_tag", identifier.as_str())), ANY_AUX_VALUE)
            }
        };
        write_ingredient(writer, descriptor, aux_value, self.count)
    }
}

impl PacketWrite for vanilla::RecipeIngredient {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let (descriptor, aux_value) = match self.descriptor {
            ItemDescriptor::Empty => (None, ANY_AUX_VALUE),
            ItemDescriptor::ItemName {
                full_name,
                aux_value,
            } => (Some(("name", full_name)), aux_value),
            ItemDescriptor::ItemTag { item_tag } => (Some(("item_tag", item_tag)), ANY_AUX_VALUE),
        };
        write_ingredient(writer, descriptor, aux_value, self.stack_size)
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

/// Shows every recipe in the recipe book, the server does not track unlocked ones.
const ALWAYS_UNLOCKED: RecipeUnlockRequirement = RecipeUnlockRequirement { context: 1 };

fn write_bedrock_uuid<W: Write>(uuid: Uuid, writer: &mut W) -> Result<(), Error> {
    let (msb, lsb) = uuid.as_u64_pair();
    writer.write_all(&msb.to_le_bytes())?;
    writer.write_all(&lsb.to_le_bytes())
}

fn write_outputs<W: Write>(
    writer: &mut W,
    outputs: impl ExactSizeIterator<Item = impl Borrow<NetworkItemDescriptor>>,
) -> Result<(), Error> {
    VarUInt(outputs.len() as u32).write(writer)?;
    for output in outputs {
        output.borrow().write_item_instance(writer)?;
    }
    Ok(())
}

impl PacketWrite for BedrockShapelessRecipe {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        write_list(writer, &self.input)?;
        write_outputs(writer, self.output.iter())?;
        write_bedrock_uuid(self.uuid, writer)?;
        self.block.write(writer)?;
        self.priority.write(writer)?;
        Some(&self.unlock_requirement).write(writer)?;
        self.recipe_network_id.write(writer)
    }
}

impl PacketWrite for vanilla::ShapelessRecipePayload {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        write_list(writer, self.input)?;
        write_outputs(writer, self.output.iter().map(NetworkItemDescriptor::from))?;
        write_bedrock_uuid(Uuid::from_u128(self.uuid), writer)?;
        self.block.write(writer)?;
        VarInt(self.priority).write(writer)?;
        Some(ALWAYS_UNLOCKED).write(writer)?;
        VarUInt(self.recipe_network_id).write(writer)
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
        write_list(writer, &self.input)?;
        write_outputs(writer, self.output.iter())?;
        write_bedrock_uuid(self.uuid, writer)?;
        self.block.write(writer)?;
        self.priority.write(writer)?;
        self.assume_symmetry.write(writer)?;
        Some(&self.unlock_requirement).write(writer)?;
        self.recipe_network_id.write(writer)
    }
}

impl PacketWrite for vanilla::ShapedRecipePayload {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        VarInt(self.width).write(writer)?;
        VarInt(self.height).write(writer)?;
        write_list(writer, self.input)?;
        write_outputs(writer, self.output.iter().map(NetworkItemDescriptor::from))?;
        write_bedrock_uuid(Uuid::from_u128(self.uuid), writer)?;
        self.block.write(writer)?;
        VarInt(self.priority).write(writer)?;
        self.assume_symmetry.write(writer)?;
        Some(ALWAYS_UNLOCKED).write(writer)?;
        VarUInt(self.recipe_network_id).write(writer)
    }
}

impl PacketWrite for vanilla::MultiRecipePayload {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        write_bedrock_uuid(Uuid::from_u128(self.multi_recipe_uuid), writer)?;
        VarUInt(self.net_id).write(writer)
    }
}

impl PacketWrite for vanilla::SmithingTransformRecipePayload {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        self.template_ingredient.write(writer)?;
        self.base_ingredient.write(writer)?;
        self.addition_ingredient.write(writer)?;
        NetworkItemDescriptor::from(&self.result).write_item_instance(writer)?;
        self.tag.write(writer)?;
        VarUInt(self.net_id).write(writer)
    }
}

impl PacketWrite for vanilla::SmithingTrimRecipePayload {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.recipe_id.write(writer)?;
        self.template_ingredient.write(writer)?;
        self.base_ingredient.write(writer)?;
        self.addition_ingredient.write(writer)?;
        self.tag.write(writer)?;
        VarUInt(self.net_id).write(writer)
    }
}

impl PacketWrite for vanilla::PotionMixDataEntry {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarInt(self.from_potion_id).write(writer)?;
        VarInt(self.from_item_aux).write(writer)?;
        VarInt(self.reagent_item_id).write(writer)?;
        VarInt(self.reagent_item_aux).write(writer)?;
        VarInt(self.to_potion_id).write(writer)?;
        VarInt(self.to_item_aux).write(writer)
    }
}

impl PacketWrite for vanilla::ContainerMixDataEntry {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarInt(self.from_item_id).write(writer)?;
        VarInt(self.reagent_item_id).write(writer)?;
        VarInt(self.to_item_id).write(writer)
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

        // An update only adds recipes, the vanilla ones are already known.
        let (vanilla_shaped, vanilla_shapeless) = if self.clean_recipes {
            (vanilla::SHAPED_RECIPES, vanilla::SHAPELESS_RECIPES)
        } else {
            (&[][..], &[][..])
        };

        VarUInt((vanilla_shaped.len() + shaped.len()) as u32).write(writer)?;
        for recipe in vanilla_shaped {
            recipe.write(writer)?;
        }
        for recipe in shaped {
            recipe.write(writer)?;
        }

        VarUInt((vanilla_shapeless.len() + shapeless.len()) as u32).write(writer)?;
        for recipe in vanilla_shapeless {
            recipe.write(writer)?;
        }
        for recipe in shapeless {
            recipe.write(writer)?;
        }

        if self.clean_recipes {
            write_list(writer, vanilla::MULTI_RECIPES)?;
            write_list(writer, vanilla::USER_DATA_SHAPELESS_RECIPES)?;
            // Shapeless and shaped chemistry recipes.
            VarUInt(0).write(writer)?;
            VarUInt(0).write(writer)?;
            write_list(writer, vanilla::SMITHING_TRANSFORM_RECIPES)?;
            write_list(writer, vanilla::SMITHING_TRIM_RECIPES)?;
            write_list(writer, vanilla::POTION_MIXES)?;
            write_list(writer, vanilla::CONTAINER_MIXES)?;
            // Material reducers.
            VarUInt(0).write(writer)?;
        } else {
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
        bedrock::types::NetworkItemDescriptor,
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
        assert_eq!(
            multi_len,
            pumpkin_data::bedrock_recipe::MULTI_RECIPES.len() as u32
        );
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
            pumpkin_data::bedrock_recipe::USER_DATA_SHAPELESS_RECIPES.len() as u32
        );
        for _ in 0..user_data_len {
            let _ = read_shapeless(cursor);
        }

        assert_eq!(VarUInt::read(cursor).unwrap().0, 0); // shapeless_chemistry
        assert_eq!(VarUInt::read(cursor).unwrap().0, 0); // shaped_chemistry

        let smithing_transform_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            smithing_transform_len,
            pumpkin_data::bedrock_recipe::SMITHING_TRANSFORM_RECIPES.len() as u32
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
            pumpkin_data::bedrock_recipe::SMITHING_TRIM_RECIPES.len() as u32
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
            pumpkin_data::bedrock_recipe::POTION_MIXES.len() as u32
        );
        for _ in 0..(potion_mix_len * 6) {
            let _ = VarInt::read(cursor).unwrap().0;
        }

        let container_mix_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            container_mix_len,
            pumpkin_data::bedrock_recipe::CONTAINER_MIXES.len() as u32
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
        assert_eq!(
            shaped_len,
            pumpkin_data::bedrock_recipe::SHAPED_RECIPES.len() as u32 + 1
        );
        let mut last_shaped_id = 0;
        for _ in 0..shaped_len {
            last_shaped_id = read_shaped(&mut cursor);
        }
        assert_eq!(last_shaped_id, dynamic_net_id);

        let shapeless_len = VarUInt::read(&mut cursor).unwrap().0;
        assert_eq!(
            shapeless_len,
            pumpkin_data::bedrock_recipe::SHAPELESS_RECIPES.len() as u32 + 1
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
}
