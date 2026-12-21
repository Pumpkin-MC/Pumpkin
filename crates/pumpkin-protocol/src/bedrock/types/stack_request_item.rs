use crate::{codec::var_uint::VarUInt, serial::PacketRead};

#[derive(Debug, PacketRead)]
#[repr(u32)]
#[serial(varint)]
pub enum StackRequestItemDescriptor {
    Empty {
        descriptor_type: u8,
    } = 0,
    ItemName {
        descriptor_type: u8,
        #[serial(min_length = 1)]
        full_name: String,
        #[serial(varint)]
        aux_value: i32,
    } = 1,
}

#[derive(Debug, PacketRead)]
pub struct StackRequestItem {
    pub descriptor: StackRequestItemDescriptor,
    pub count: u16,
    pub block_runtime_id: VarUInt,
    #[serial(max_items = 1_048_576)]
    pub extra_data: Vec<u8>,
}

#[derive(Debug, PacketRead)]
#[repr(u32)]
#[serial(varint)]
pub enum ItemDescriptorData {
    Empty {
        descriptor_type: u8,
    } = 0,
    ItemName {
        descriptor_type: u8,
        #[serial(min_length = 1)]
        full_name: String,
        #[serial(varint)]
        aux_value: i32,
    } = 1,
    Molang {
        descriptor_type: u8,
        #[serial(min_length = 1)]
        tag_expression: String,
        molang_version: i16,
    } = 2,
    ItemTag {
        descriptor_type: u8,
        #[serial(min_length = 1)]
        item_tag: String,
    } = 3,
}

#[derive(Debug, PacketRead)]
pub struct RecipeIngredientData {
    pub descriptor: ItemDescriptorData,
    pub stack_size: u16,
}
