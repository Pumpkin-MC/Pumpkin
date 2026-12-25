// Last verified for v2259

use crate::{bedrock::types::ItemStackRequest, serial::PacketRead};
use pumpkin_macros::packet;

const MAX_REQUESTS: u32 = 100;

/// A batch of item stack requests sent by the client to manipulate inventory slots.
#[derive(Debug, PacketRead)]
#[packet(147)]
pub struct SItemStackRequest {
    /// List of item stack requests to execute sequentially.
    #[serial(max_items = MAX_REQUESTS)]
    pub requests: Vec<ItemStackRequest>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::{
            network_item::{ContainerName, FullContainerName},
            types::{
                ItemDescriptorData, ItemStackRequestAction, ItemStackRequestSlotInfo,
                StackRequestItem,
            },
        },
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketWrite,
    };

    #[test]
    fn stack_request_slot_uses_raw_i32_network_id() {
        let slot = ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name: ContainerName::Inventory,
                dynamic_id: None,
            },
            slot_id: 4,
            stack_id: -2,
        };
        let mut encoded = Vec::new();
        slot.write(&mut encoded).unwrap();

        assert_eq!(&encoded[encoded.len() - 4..], &(-2i32).to_le_bytes());
        let decoded = ItemStackRequestSlotInfo::read(&mut encoded.as_slice()).unwrap();
        assert_eq!(decoded.stack_id, -2);
    }

    #[test]
    fn craft_result_item_uses_descriptor_backed_cereal_format() {
        let mut encoded = Vec::new();
        VarUInt(1).write(&mut encoded).unwrap();
        1u8.write(&mut encoded).unwrap();
        "minecraft:stone".to_string().write(&mut encoded).unwrap();
        VarInt(-1).write(&mut encoded).unwrap();
        2i16.write(&mut encoded).unwrap();
        VarUInt(3).write(&mut encoded).unwrap();
        VarUInt(2).write(&mut encoded).unwrap();
        encoded.extend_from_slice(&[0xaa, 0xbb]);

        let item = StackRequestItem::read(&mut encoded.as_slice()).unwrap();
        let ItemDescriptorData::ItemName {
            full_name,
            aux_value,
            ..
        } = item.descriptor
        else {
            panic!("expected an item name descriptor");
        };
        assert_eq!(full_name, "minecraft:stone");
        assert_eq!(aux_value, -1);
        assert_eq!(item.count, 2);
        assert_eq!(item.block_runtime_id, VarUInt(3));
        assert_eq!(item.extra_data, [0xaa, 0xbb]);
    }

    #[test]
    fn craft_result_item_accepts_tag_descriptors() {
        let mut encoded = Vec::new();
        VarUInt(3).write(&mut encoded).unwrap();
        3u8.write(&mut encoded).unwrap();
        "minecraft:planks".write(&mut encoded).unwrap();
        1u16.write(&mut encoded).unwrap();
        VarUInt(0).write(&mut encoded).unwrap();
        VarUInt(0).write(&mut encoded).unwrap();
        let mut data = encoded.as_slice();
        StackRequestItem::read(&mut data).unwrap();
        assert!(data.is_empty());
    }

    #[test]
    fn craft_results_deprecated_action_variant_18_decodes() {
        let mut encoded = Vec::new();
        VarUInt(18).write(&mut encoded).unwrap();
        20u8.write(&mut encoded).unwrap();
        VarUInt(1).write(&mut encoded).unwrap();
        VarUInt(0).write(&mut encoded).unwrap();
        0u8.write(&mut encoded).unwrap();
        1u16.write(&mut encoded).unwrap();
        VarUInt(0).write(&mut encoded).unwrap();
        VarUInt(0).write(&mut encoded).unwrap();
        1u8.write(&mut encoded).unwrap();

        let action = ItemStackRequestAction::read(&mut encoded.as_slice()).unwrap();
        match action {
            ItemStackRequestAction::CraftResultsDeprecated {
                result_items,
                times_crafted,
                ..
            } => {
                assert_eq!(result_items.len(), 1);
                assert_eq!(times_crafted, 1);
            }
            _ => panic!("Expected CraftResultsDeprecated"),
        }

        let no_results = [18, 20, 0, 1];
        assert!(ItemStackRequestAction::read(&mut no_results.as_slice()).is_err());
    }
}
