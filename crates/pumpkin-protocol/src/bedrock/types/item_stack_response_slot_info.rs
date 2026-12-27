use std::io::{Error, Write};

use crate::{VarInt, serial::PacketWrite};

/// Slot update information resulting from an approved item stack request.
#[derive(Debug, Clone)]
pub struct ItemStackResponseSlotInfo {
    /// Slot index requested by the client.
    pub requested_slot: u8,
    /// Destination slot index allocated by the server.
    pub slot: u8,
    /// Item count in the slot.
    pub amount: u8,
    /// Unique network stack ID assigned to the slot's item stack.
    pub item_stack_net_id: i32,
    /// Custom display name assigned to the item.
    pub custom_name: String,
    /// Filtered custom display name.
    pub filtered_custom_name: Option<String>,
    /// Durability correction delta.
    pub durability_correction: i32,
}

impl PacketWrite for ItemStackResponseSlotInfo {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if !(-32768..=32767).contains(&self.durability_correction) {
            return Err(Error::new(
                std::io::ErrorKind::InvalidInput,
                "durability correction must fit in an i16",
            ));
        }
        self.requested_slot.write(writer)?;
        self.slot.write(writer)?;
        self.amount.write(writer)?;
        (self.item_stack_net_id > 0).write(writer)?;
        if self.item_stack_net_id > 0 {
            VarInt(self.item_stack_net_id).write(writer)?;
        }
        self.custom_name.write(writer)?;
        self.filtered_custom_name.write(writer)?;
        VarInt(self.durability_correction).write(writer)
    }
}
