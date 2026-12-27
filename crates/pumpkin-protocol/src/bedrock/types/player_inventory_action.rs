use crate::{
    bedrock::types::{
        LegacySetItemSlot, UseItemTransactionData, legacy_set_item_slot::MAX_COLLECTION_LENGTH,
    },
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
pub struct PlayerInventoryAction {
    #[serial(varint)]
    pub legacy_request_id: i32,
    #[serial(max_items = MAX_COLLECTION_LENGTH)]
    pub legacy_slots: Option<Vec<LegacySetItemSlot>>,
    pub transaction: UseItemTransactionData,
}
