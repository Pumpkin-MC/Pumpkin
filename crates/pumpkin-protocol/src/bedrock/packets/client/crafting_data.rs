// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{
        ContainerMixDataEntry, MaterialReducerDataEntry, MultiRecipePayload, PotionMixDataEntry,
        ShapedRecipePayload, ShapelessRecipePayload, SmithingTransformRecipePayload,
        SmithingTrimRecipePayload,
    },
    serial::PacketWrite,
};

use pumpkin_data::bedrock_recipe as generated;

/// Sent by the server to send all crafting and smelting recipes available in the world.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/crafting-data-packet/>
#[derive(PacketWrite)]
#[packet(52)]
pub struct CCraftingData {
    pub shaped_recipes: Vec<ShapedRecipePayload>,
    pub shapeless_recipes: Vec<ShapelessRecipePayload>,
    pub multi_recipes: Vec<MultiRecipePayload>,
    pub user_data_shapeless_recipes: Vec<ShapelessRecipePayload>,
    pub shapeless_chemistry_recipes: Vec<ShapelessRecipePayload>,
    pub shaped_chemistry_recipes: Vec<ShapedRecipePayload>,
    pub smithing_transform_recipes: Vec<SmithingTransformRecipePayload>,
    pub smithing_trim_recipes: Vec<SmithingTrimRecipePayload>,
    pub potion_mixes: Vec<PotionMixDataEntry>,
    pub container_mixes: Vec<ContainerMixDataEntry>,
    pub material_reducers: Vec<MaterialReducerDataEntry>,
    pub clear_recipes: bool,
}

impl CCraftingData {
    #[must_use]
    pub fn vanilla() -> Self {
        Self {
            shaped_recipes: generated::SHAPED_RECIPES.iter().map(Into::into).collect(),
            shapeless_recipes: generated::SHAPELESS_RECIPES
                .iter()
                .map(Into::into)
                .collect(),
            multi_recipes: generated::MULTI_RECIPES.iter().map(Into::into).collect(),
            user_data_shapeless_recipes: generated::USER_DATA_SHAPELESS_RECIPES
                .iter()
                .map(Into::into)
                .collect(),
            shapeless_chemistry_recipes: Vec::new(),
            shaped_chemistry_recipes: Vec::new(),
            smithing_transform_recipes: generated::SMITHING_TRANSFORM_RECIPES
                .iter()
                .map(Into::into)
                .collect(),
            smithing_trim_recipes: generated::SMITHING_TRIM_RECIPES
                .iter()
                .map(Into::into)
                .collect(),
            potion_mixes: generated::POTION_MIXES.iter().map(Into::into).collect(),
            container_mixes: generated::CONTAINER_MIXES.iter().map(Into::into).collect(),
            material_reducers: Vec::new(),
            clear_recipes: true,
        }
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
                ItemDescriptor, RecipeIngredient, RecipeIngredient_Legacy, RecipeUnlockRequirement,
                ShapedRecipePayload, ShapelessRecipePayload,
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

    fn tag_ingredient(item_tag: &str) -> RecipeIngredient_Legacy {
        RecipeIngredient_Legacy::from(RecipeIngredient {
            descriptor: ItemDescriptor::ItemTag {
                item_tag: item_tag.to_string(),
            },
            stack_size: 1,
        })
    }

    fn item_ingredient(full_name: &str, aux_value: i32) -> RecipeIngredient_Legacy {
        RecipeIngredient_Legacy::from(RecipeIngredient {
            descriptor: ItemDescriptor::ItemName {
                full_name: full_name.to_string(),
                aux_value,
            },
            stack_size: 1,
        })
    }

    #[test]
    fn item_tag_descriptor_uses_bedrock_recipe_wire_format() {
        let mut encoded = Vec::new();
        tag_ingredient("minecraft:planks")
            .write(&mut encoded)
            .unwrap();

        let mut expected = vec![1, 8];
        expected.extend_from_slice(b"item_tag");
        expected.push(16);
        expected.extend_from_slice(b"minecraft:planks");
        expected.extend_from_slice(&[0xfe, 0xff, 0x03, 0x02]);
        assert_eq!(encoded, expected);
    }

    fn sample_dynamic_packet(dynamic_net_id: u32, clear_recipes: bool) -> CCraftingData {
        let output_item = |stack_size| NetworkItemDescriptor {
            id: 323,
            stack_size,
            aux_value: 0,
            block_runtime_id: 0,
            nbt_data: pumpkin_nbt::Nbt::default(),
            place_on_blocks: Vec::new(),
            destroy_blocks: Vec::new(),
            shield_blocking_tick: 0,
        };

        let mut packet = if clear_recipes {
            CCraftingData::vanilla()
        } else {
            CCraftingData {
                shaped_recipes: Vec::new(),
                shapeless_recipes: Vec::new(),
                multi_recipes: Vec::new(),
                user_data_shapeless_recipes: Vec::new(),
                shapeless_chemistry_recipes: Vec::new(),
                shaped_chemistry_recipes: Vec::new(),
                smithing_transform_recipes: Vec::new(),
                smithing_trim_recipes: Vec::new(),
                potion_mixes: Vec::new(),
                container_mixes: Vec::new(),
                material_reducers: Vec::new(),
                clear_recipes: false,
            }
        };

        packet.shaped_recipes.push(ShapedRecipePayload {
            recipe_id: "pumpkin:test_shaped".to_string(),
            width: 1,
            height: 1,
            input: vec![tag_ingredient("minecraft:planks")],
            output: vec![output_item(2)],
            uuid: Uuid::from_u128(1),
            block: "crafting_table".to_string(),
            priority: 1,
            assume_symmetry: true,
            unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
            recipe_network_id: dynamic_net_id,
        });
        packet.shapeless_recipes.push(ShapelessRecipePayload {
            recipe_id: "pumpkin:test_shapeless".to_string(),
            input: vec![item_ingredient("minecraft:stick", 0)],
            output: vec![output_item(1)],
            uuid: Uuid::from_u128(2),
            block: "crafting_table".to_string(),
            priority: 1,
            unlock_requirement: Some(RecipeUnlockRequirement::ALWAYS_UNLOCKED),
            recipe_network_id: dynamic_net_id + 1,
        });

        packet
    }

    #[test]
    fn incremental_recipes_encode_endstone_layout() {
        let packet = sample_dynamic_packet(5, false);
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
        // 3. multi_recipes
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

        // 4. user_data_shapeless_recipes
        let user_data_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            user_data_len,
            pumpkin_data::bedrock_recipe::USER_DATA_SHAPELESS_RECIPES.len() as u32
        );
        for _ in 0..user_data_len {
            let _ = read_shapeless(cursor);
        }

        // 5. shapeless_chemistry_recipes
        let shapeless_chemistry_len = VarUInt::read(cursor).unwrap().0;
        for _ in 0..shapeless_chemistry_len {
            let _ = read_shapeless(cursor);
        }

        // 6. shaped_chemistry_recipes)
        let shapeed_chemistry_len = VarUInt::read(cursor).unwrap().0;
        for _ in 0..shapeed_chemistry_len {
            let _ = read_shaped(cursor);
        }

        // 7. smithing_transform_recipes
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
            let _block = read_str(cursor);
            let _net_id = VarUInt::read(cursor).unwrap().0;
        }

        // 8. smithing_trim_recipes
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
            let _block = read_str(cursor);
            max_static_net_id = VarUInt::read(cursor).unwrap().0;
        }
        assert_eq!(max_static_net_id + 1, expected_next_net_id);

        // 9. potion_mixes
        let potion_mix_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            potion_mix_len,
            pumpkin_data::bedrock_recipe::POTION_MIXES.len() as u32
        );
        for _ in 0..(potion_mix_len * 6) {
            let _ = VarInt::read(cursor).unwrap().0;
        }

        // 10. container_mixes
        let container_mix_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(
            container_mix_len,
            pumpkin_data::bedrock_recipe::CONTAINER_MIXES.len() as u32
        );
        for _ in 0..(container_mix_len * 3) {
            let _ = VarInt::read(cursor).unwrap().0;
        }

        // 11. material_reducers
        let material_reducers_len = VarUInt::read(cursor).unwrap().0;
        assert_eq!(material_reducers_len, 0);
    }

    #[test]
    fn full_bedrock_crafting_data_wire_payload_decodes_cleanly() {
        let dynamic_net_id = pumpkin_data::bedrock_recipe::NEXT_RECIPE_NETWORK_ID;
        let packet = sample_dynamic_packet(dynamic_net_id, true);
        eprintln!("{:#?}", packet.shaped_recipes);
        assert!(packet.clear_recipes);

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
