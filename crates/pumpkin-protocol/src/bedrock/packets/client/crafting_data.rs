// Last verified for v2259

use crate::{bedrock::types::BedrockRecipe, codec::var_uint::VarUInt, serial::PacketWrite};
use pumpkin_macros::packet;
use std::io::{Error, Write};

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
        bedrock::{
            network_item::NetworkItemDescriptor,
            types::{
                BedrockRecipe, BedrockShapedRecipe, BedrockShapelessRecipe, ItemDescriptorCount,
                RecipeUnlockRequirement,
            },
        },
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::{PacketRead, PacketWrite},
    };

    use super::CCraftingData;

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
                unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
                recipe_network_id: VarUInt(dynamic_net_id),
            }),
            BedrockRecipe::Shapeless(BedrockShapelessRecipe {
                recipe_id: "pumpkin:test_shapeless".to_string(),
                input: vec![ItemDescriptorCount::item("minecraft:stick".to_string(), 0)],
                output: vec![output_item(1)],
                uuid: Uuid::from_u128(2),
                block: "crafting_table".to_string(),
                priority: VarInt(1),
                unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
                recipe_network_id: VarUInt(dynamic_net_id + 1),
            }),
        ]
    }

    #[test]
    fn incremental_recipes_encode_endstone_layout() {
        let packet = CCraftingData {
            recipes: sample_dynamic_recipes(5),
            clean_recipes: false,
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        let result = |count| [&[0x86, 0x05, count, 0, 0, 0, 10][..], &[0; 10]].concat();
        let uuid = |lsb| [&[0; 8][..], &[lsb, 0, 0, 0, 0, 0, 0, 0]].concat();
        let expected = [
            b"\x01\x13pumpkin:test_shaped\x02\x02".as_slice(),
            b"\x01\x01\x08item_tag\x10minecraft:planks\xfe\xff\x03\x02",
            b"\x01",
            &result(2),
            &uuid(1),
            b"\x0ecrafting_table\x02\x01\x01\x02\x00\x05",
            b"\x01\x16pumpkin:test_shapeless",
            b"\x01\x01\x04name\x0fminecraft:stick\x00\x02",
            b"\x01",
            &result(1),
            &uuid(2),
            b"\x0ecrafting_table\x02\x01\x02\x00\x06",
            &[0; 9],
            &[0],
        ]
        .concat();
        assert_eq!(encoded, expected);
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
}
