use std::io::{Error, Write};

use crate::{bedrock::types::ItemStackResponseInfo, codec::var_uint::VarUInt, serial::PacketWrite};
use pumpkin_macros::packet;

/// Sent by the server to approve or reject item stack requests and sync modified slots.
#[derive(Debug, Clone)]
#[packet(148)]
pub struct CItemStackResponse {
    /// List of response statuses corresponding to client requests.
    pub responses: Vec<ItemStackResponseInfo>,
}

impl PacketWrite for CItemStackResponse {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if self.responses.len() > 4096 {
            return Err(Error::new(
                std::io::ErrorKind::InvalidInput,
                "item stack response count exceeds 4096",
            ));
        }
        VarUInt(self.responses.len() as u32).write(writer)?;
        for response in &self.responses {
            response.write(writer)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bedrock::types::ItemStackResponseSlotInfo, codec::var_int::VarInt};

    #[test]
    fn rejects_out_of_range_durability_correction() {
        let slot = ItemStackResponseSlotInfo {
            requested_slot: 0,
            slot: 0,
            amount: 1,
            item_stack_net_id: VarInt(1),
            custom_name: String::new(),
            filtered_custom_name: String::new(),
            durability_correction: VarInt(32768),
        };
        assert!(slot.write(&mut Vec::new()).is_err());
    }
}
