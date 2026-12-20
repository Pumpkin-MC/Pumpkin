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
    use crate::{bedrock::types::ItemStackResponseSlotInfo, codec::var_int::VarInt};

    #[test]
    fn rejects_out_of_range_durability_correction() {
        let slot = ItemStackResponseSlotInfo {
            requested_slot: 0,
            slot: 0,
            amount: 1,
            item_stack_net_id: VarInt(1),
            custom_name: String::new(),
            filtered_custom_name: String::new(),
            durability_correction: VarInt(32768),
        };
        assert!(slot.write(&mut Vec::new()).is_err());
    }
}
