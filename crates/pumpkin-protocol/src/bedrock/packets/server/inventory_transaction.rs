// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{
        LegacySetItemSlot, TransactionData, legacy_set_item_slot::MAX_COLLECTION_LENGTH,
    },
    codec::var_int::VarInt,
    serial::PacketRead,
};

pub const WINDOW_ID_INVENTORY: i32 = 0;
pub const WINDOW_ID_OFF_HAND: i32 = 119;
pub const WINDOW_ID_ARMOUR: i32 = 120;
pub const WINDOW_ID_UI: i32 = 124;

/// Sent by the client when performing complex inventory interactions, item usages, and entity attacks.
#[derive(Debug, PacketRead)]
#[packet(30)]
pub struct SInventoryTransaction {
    /// Legacy transaction request ID used for rollback tracking.
    pub legacy_request_id: VarInt,
    /// Legacy slot modification entries.
    #[serial(max_items = MAX_COLLECTION_LENGTH)]
    pub legacy_set_item_slots: Option<Vec<LegacySetItemSlot>>,
    /// Specialized transaction payload corresponding to the transaction type.
    pub transaction_data: TransactionData,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::types::HandSlot;

    #[test]
    fn decodes_use_item_transaction_with_empty_hand() {
        let payload = [
            0x00, 0x00, 0x02, 0x00, 0x00, 0x01, 0xec, 0x04, 0x80, 0x01, 0xcb, 0x06, 0x03, 0x00,
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8c, 0xf6, 0x9b, 0x43, 0x72,
            0x3d, 0x83, 0x42, 0xf3, 0xe1, 0xd1, 0xc3, 0x00, 0x90, 0x61, 0x3f, 0x00, 0x8d, 0x26,
            0x3f, 0x00, 0x00, 0x80, 0x3f, 0xfd, 0x59, 0x01, 0x00,
        ];
        let mut reader = payload.as_slice();

        let packet = SInventoryTransaction::read(&mut reader).unwrap();
        let TransactionData::UseItem(data) = packet.transaction_data else {
            panic!("expected use-item transaction");
        };

        assert_eq!(data.action_type.0, 0);
        assert_eq!(data.hand, HandSlot::Offhand);
        assert_eq!(data.item_in_hand.id.0, 0);
        assert_eq!(data.block_face, 3);
        assert!(reader.is_empty());
    }

    #[test]
    fn decodes_use_item_transaction_with_crafting_table() {
        let payload = [
            0x00, 0x00, 0x02, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x3a, 0x00, 0x01, 0x00, 0x00,
            0x00, 0xfd, 0x59, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xa6, 0x05, 0x7e, 0xd9,
            0x06, 0x01, 0x04, 0x00, 0x3a, 0x00, 0x01, 0x00, 0x00, 0x00, 0xfd, 0x59, 0x0a, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5f, 0x0f, 0xaa, 0x43, 0x72,
            0x3d, 0x83, 0x42, 0xb8, 0x39, 0xd5, 0xc3, 0x00, 0x16, 0x15, 0x3f, 0x00, 0x00, 0x80,
            0x3f, 0x00, 0xc8, 0x81, 0x3e, 0xb6, 0x5e, 0x01, 0x00,
        ];
        let mut reader = payload.as_slice();
        let packet = SInventoryTransaction::read(&mut reader).unwrap();
        let TransactionData::UseItem(data) = packet.transaction_data else {
            panic!("expected use-item transaction");
        };

        assert_eq!(data.actions.len(), 1);
        assert_eq!(data.actions[0].old_item.id.0, 58);
        assert_eq!(data.actions[0].new_item.id.0, 0);
        assert_eq!(data.action_type.0, 0);
        assert_eq!(data.block_face, 1);
        assert_eq!(data.hot_bar_slot.0, 2);
        assert_eq!(data.hand, HandSlot::Mainhand);
        assert_eq!(data.item_in_hand.id.0, 58);
        assert_eq!(data.item_in_hand.stack_size, 1);
        assert_eq!(data.item_in_hand.block_runtime_id.0, 11_517);
        assert!(reader.is_empty());
    }
}
