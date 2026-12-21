use std::io::{Error, Read};

use crate::{
    bedrock::network_item::NetworkItemDescriptor, codec::var_uint::VarUInt, serial::PacketRead,
};

pub const MAX_INVENTORY_ACTIONS: u32 = 100;

#[derive(Debug)]
pub struct InventoryAction {
    pub source_type: u32,
    pub window_id: Option<i32>,
    pub source_flags: Option<u32>,
    pub inventory_slot: u32,
    pub old_item: NetworkItemDescriptor,
    pub new_item: NetworkItemDescriptor,
}

impl PacketRead for InventoryAction {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let source_type = VarUInt::read(buf)?.0;
        let window_id = if bool::read(buf)? {
            Some(i32::from(i8::read(buf)?))
        } else {
            None
        };
        let source_flags = if bool::read(buf)? {
            Some(VarUInt::read(buf)?.0)
        } else {
            None
        };

        let inventory_slot = VarUInt::read(buf)?.0;

        let old_item = NetworkItemDescriptor::read(buf)?;
        let new_item = NetworkItemDescriptor::read(buf)?;

        Ok(Self {
            source_type,
            window_id,
            source_flags,
            inventory_slot,
            old_item,
            new_item,
        })
    }
}
