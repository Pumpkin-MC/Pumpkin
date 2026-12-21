use crate::serial::PacketWrite;

#[derive(Default, PacketWrite)]
pub struct PropertySyncData {
    pub int_entries_list: Vec<PropertySyncIntEntry>,
    pub float_entries_list: Vec<PropertySyncFloatEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
pub struct PropertySyncIntEntry {
    #[serial(varint)]
    pub property_index: u32,
    #[serial(varint)]
    pub data: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, PacketWrite)]
pub struct PropertySyncFloatEntry {
    #[serial(varint)]
    pub property_index: u32,
    pub data: f32,
}
