use crate::{
    bedrock::types::{ItemStackRequestAction, legacy_set_item_slot::MAX_COLLECTION_LENGTH},
    serial::PacketRead,
};

/// An individual inventory request containing slot manipulation actions.
#[derive(Debug, PacketRead)]
pub struct ItemStackRequest {
    /// Client-assigned sequence ID identifying this request for response correlation.
    #[serial(varint)]
    pub request_id: i32,
    /// Ordered actions that modify inventory slots (take, place, swap, craft, etc.).
    #[serial(min_items = 1, max_items = 100)]
    pub actions: Vec<ItemStackRequestAction>,
    /// Filter strings for text filtering when renaming items.
    #[serial(max_items = MAX_COLLECTION_LENGTH, max_item_length = 1000)]
    pub filter_strings: Vec<String>,
    /// Reason code for profanity or server filtering checks.
    pub filter_cause: i32,
}
