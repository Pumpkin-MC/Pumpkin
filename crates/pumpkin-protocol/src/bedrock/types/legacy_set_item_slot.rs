use crate::serial::PacketRead;

#[derive(Debug, PacketRead)]
pub struct LegacySetItemSlot {
    pub container_id: u8,
    #[serial(max_items = MAX_COLLECTION_LENGTH)]
    pub slots: Vec<u8>,
}

pub(in crate::bedrock) const MAX_COLLECTION_LENGTH: u32 = 1024;
