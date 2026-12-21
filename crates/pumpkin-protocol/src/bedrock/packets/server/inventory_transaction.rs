use std::io::{Error, ErrorKind, Read};

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{
        InventoryAction, LegacySetItemSlot, MAX_INVENTORY_ACTIONS, MismatchTransactionData,
        NormalTransactionData, ReleaseItemTransactionData, TransactionData,
        UseItemOnEntityTransactionData, UseItemTransactionData,
        legacy_set_item_slot::{MAX_COLLECTION_LENGTH, collection_length},
    },
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::PacketRead,
};

pub const WINDOW_ID_INVENTORY: i32 = 0;
pub const WINDOW_ID_OFF_HAND: i32 = 119;
pub const WINDOW_ID_ARMOUR: i32 = 120;
pub const WINDOW_ID_UI: i32 = 124;

#[derive(Debug)]
/// Sent by the client when performing complex inventory interactions, item usages, and entity attacks.
#[packet(30)]
pub struct SInventoryTransaction {
    /// Legacy transaction request ID used for rollback tracking.
    pub legacy_request_id: VarInt,
    /// Legacy slot modification entries.
    pub legacy_set_item_slots: Vec<LegacySetItemSlot>,
    /// Whether action elements are present in the transaction.
    pub has_value: bool,
    /// List of slot modification actions composing this transaction.
    pub actions: Vec<InventoryAction>,
    /// Transaction category type (`Normal`, `Mismatch`, `ItemUse`, `ItemUseOnEntity`, `ItemRelease`).
    pub transaction_type: VarUInt,
    /// Specialized transaction payload corresponding to the transaction type.
    pub transaction_data: TransactionData,
}

impl PacketRead for SInventoryTransaction {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let legacy_request_id = VarInt::read(buf)?;

        let has_legacy_slots = bool::read(buf)?;
        let mut legacy_set_item_slots = Vec::new();
        if has_legacy_slots {
            let len = collection_length(buf, "legacy item slot groups", MAX_COLLECTION_LENGTH)?;
            legacy_set_item_slots.reserve(len);
            for _ in 0..len {
                legacy_set_item_slots.push(LegacySetItemSlot::read(buf)?);
            }
        }

        let transaction_type = VarUInt::read(buf)?;

        let actions_len = collection_length(buf, "inventory actions", MAX_INVENTORY_ACTIONS)?;
        let mut actions = Vec::with_capacity(actions_len);
        for _ in 0..actions_len {
            actions.push(InventoryAction::read(buf)?);
        }
        let has_value = !actions.is_empty();

        let transaction_data = match transaction_type.0 {
            0 => TransactionData::Normal(NormalTransactionData::read(buf)?),
            1 => TransactionData::Mismatch(MismatchTransactionData::read(buf)?),
            2 => TransactionData::UseItem(UseItemTransactionData::read(buf)?),
            3 => TransactionData::UseItemOnEntity(UseItemOnEntityTransactionData::read(buf)?),
            4 => TransactionData::ReleaseItem(ReleaseItemTransactionData::read(buf)?),
            _ => {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("Unknown inventory transaction type: {}", transaction_type.0),
                ));
            }
        };

        Ok(Self {
            legacy_request_id,
            legacy_set_item_slots,
            has_value,
            actions,
            transaction_type,
            transaction_data,
        })
    }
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

        assert_eq!(packet.actions.len(), 1);
        assert_eq!(packet.actions[0].old_item.id.0, 58);
        assert_eq!(packet.actions[0].new_item.id.0, 0);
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
