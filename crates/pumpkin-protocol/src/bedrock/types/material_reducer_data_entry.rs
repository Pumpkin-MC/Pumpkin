use crate::{bedrock::types::MaterialReducerEntryOutput, serial::PacketWrite};

#[derive(Debug, PacketWrite)]
pub struct MaterialReducerDataEntry {
    #[serial(varint)]
    pub from_item_key: i32,
    pub item_ids_and_counts: Vec<MaterialReducerEntryOutput>,
}
