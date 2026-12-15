use std::io::{Error, ErrorKind, Read};

use crate::{bedrock::types::ItemStackRequest, codec::var_uint::VarUInt, serial::PacketRead};
use pumpkin_macros::packet;

const MAX_COLLECTION_LENGTH: u32 = 1024;

fn collection_length<R: Read>(reader: &mut R, name: &str) -> Result<usize, Error> {
    let len = VarUInt::read(reader)?.0;
    if len > MAX_COLLECTION_LENGTH {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{name} length {len} exceeds {MAX_COLLECTION_LENGTH}"),
        ));
    }
    Ok(len as usize)
}

/// A batch of item stack requests sent by the client to manipulate inventory slots.
#[derive(Debug)]
#[packet(147)]
pub struct SItemStackRequest {
    /// List of item stack requests to execute sequentially.
    pub requests: Vec<ItemStackRequest>,
}

impl PacketRead for SItemStackRequest {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let requests_len = collection_length(buf, "item stack requests")?;
        let mut requests = Vec::with_capacity(requests_len);
        for _ in 0..requests_len {
            requests.push(ItemStackRequest::read(buf)?);
        }
        Ok(Self { requests })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::{
            network_item::{ContainerName, FullContainerName},
            types::{ItemStackRequestAction, ItemStackRequestSlotInfo, StackRequestItem},
        },
        codec::var_int::VarInt,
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
        assert_eq!(item.identifier.as_deref(), Some("minecraft:stone"));
        assert_eq!(item.metadata_value, VarInt(-1));
        assert_eq!(item.count, 2);
        assert_eq!(item.block_runtime_id, VarUInt(3));
        assert_eq!(item.extra_data, [0xaa, 0xbb]);
    }

    #[test]
    fn craft_result_item_rejects_non_default_descriptors() {
        let mut encoded = Vec::new();
        VarUInt(2).write(&mut encoded).unwrap();
        2u8.write(&mut encoded).unwrap();
        assert!(StackRequestItem::read(&mut encoded.as_slice()).is_err());
    }

    #[test]
    fn craft_results_deprecated_action_variant_18_decodes() {
        let mut encoded = Vec::new();
        VarUInt(18).write(&mut encoded).unwrap();
        0u8.write(&mut encoded).unwrap();
        VarUInt(0).write(&mut encoded).unwrap();
        1u8.write(&mut encoded).unwrap();

        let action = ItemStackRequestAction::read(&mut encoded.as_slice()).unwrap();
        match action {
            ItemStackRequestAction::CraftResultsDeprecated {
                result_items,
                times_crafted,
            } => {
                assert!(result_items.is_empty());
                assert_eq!(times_crafted, 1);
            }
            _ => panic!("Expected CraftResultsDeprecated"),
        }
    }
}
