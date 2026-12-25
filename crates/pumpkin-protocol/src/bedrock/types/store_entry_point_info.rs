use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct StoreEntryPointInfo {
    store_id: String,
    store_name: String,
}
