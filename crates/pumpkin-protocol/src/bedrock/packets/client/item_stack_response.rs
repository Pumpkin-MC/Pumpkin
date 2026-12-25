// Last verified for v2259

use crate::{bedrock::types::ItemStackResponseInfo, serial::PacketWrite};
use pumpkin_macros::packet;

/// Sent by the server to approve or reject item stack requests and sync modified slots.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/item-stack-response-packet/>
#[derive(Debug, Clone, PacketWrite)]
#[packet(148)]
pub struct CItemStackResponse {
    /// List of response statuses corresponding to client requests.
    pub responses: Vec<ItemStackResponseInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::{
            network_item::{ContainerName, FullContainerName},
            types::{ItemStackResponseContainerInfo, ItemStackResponseSlotInfo},
        },
        codec::var_int::VarInt,
    };

    #[test]
    fn responses_encode_endstone_layout() {
        let packet = CItemStackResponse {
            responses: vec![
                ItemStackResponseInfo {
                    result: 0,
                    client_request_id: VarInt(-1),
                    containers: Some(vec![ItemStackResponseContainerInfo {
                        full_container_name: FullContainerName {
                            container_name: ContainerName::HotBar,
                            dynamic_id: None,
                        },
                        slots: vec![ItemStackResponseSlotInfo {
                            requested_slot: 3,
                            slot: 4,
                            amount: 5,
                            item_stack_net_id: VarInt(6),
                            custom_name: "a".to_string(),
                            filtered_custom_name: None,
                            durability_correction: VarInt(-2),
                        }],
                    }]),
                },
                ItemStackResponseInfo {
                    result: 1,
                    client_request_id: VarInt(-3),
                    containers: None,
                },
            ],
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();
        assert_eq!(
            encoded,
            [
                2, 0, 1, 1, 1, 28, 0, 1, 3, 4, 5, 1, 12, 1, b'a', 0, 3, 1, 5, 0
            ]
        );
    }

    #[test]
    fn rejects_out_of_range_durability_correction() {
        let slot = ItemStackResponseSlotInfo {
            requested_slot: 0,
            slot: 0,
            amount: 1,
            item_stack_net_id: VarInt(1),
            custom_name: String::new(),
            filtered_custom_name: None,
            durability_correction: VarInt(32768),
        };
        assert!(slot.write(&mut Vec::new()).is_err());
    }
}
