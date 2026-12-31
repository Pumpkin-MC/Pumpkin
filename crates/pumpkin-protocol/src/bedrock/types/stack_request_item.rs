use crate::{bedrock::types::ItemDescriptor, serial::PacketRead};

#[derive(Debug, PacketRead)]
pub struct StackRequestItem {
    pub descriptor: ItemDescriptor,
    pub count: u16,
    #[serial(varint)]
    pub block_runtime_id: u32,
    #[serial(max_items = 1_048_576)]
    pub extra_data: Vec<u8>,
}
