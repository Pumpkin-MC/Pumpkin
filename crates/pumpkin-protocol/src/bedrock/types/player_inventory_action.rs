use std::io::{Error, Read};

use crate::{
    VarInt,
    bedrock::types::{
        InventoryAction, LegacySetItemSlot, MAX_INVENTORY_ACTIONS, PlayerUseItemTransactionData,
        legacy_set_item_slot::{MAX_COLLECTION_LENGTH, collection_length},
    },
    serial::PacketRead,
};

#[derive(Debug)]
pub struct PlayerInventoryAction {
    pub legacy_request_id: VarInt,
    pub legacy_slots: Vec<LegacySetItemSlot>,
    pub actions: Vec<InventoryAction>,
    pub transaction: PlayerUseItemTransactionData,
}

impl PacketRead for PlayerInventoryAction {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let legacy_request_id = VarInt::read(buf)?;
        let mut legacy_slots = Vec::new();
        if bool::read(buf)? {
            let slots_len =
                collection_length(buf, "legacy item slot groups", MAX_COLLECTION_LENGTH)?;
            legacy_slots.reserve(slots_len.min(64));
            for _ in 0..slots_len {
                legacy_slots.push(LegacySetItemSlot::read(buf)?);
            }
        }
        let mut actions = Vec::new();
        let actions_len = collection_length(buf, "inventory actions", MAX_INVENTORY_ACTIONS)?;
        actions.reserve(actions_len.min(64));
        for _ in 0..actions_len {
            actions.push(InventoryAction::read(buf)?);
        }
        let transaction = PlayerUseItemTransactionData::read(buf)?;
        Ok(Self {
            legacy_request_id,
            legacy_slots,
            actions,
            transaction,
        })
    }
}
