use crate::serial::PacketWrite;

#[derive(Debug, PacketWrite)]
pub struct MaterialReducerEntryOutput {
    #[serial(varint)]
    pub item_id: i32,
    #[serial(varint)]
    pub item_count: i32,
}
