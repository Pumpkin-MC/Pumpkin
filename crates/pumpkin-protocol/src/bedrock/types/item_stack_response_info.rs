use std::io::{Error, Write};

use crate::{
    VarInt, bedrock::types::ItemStackResponseContainerInfo, codec::var_uint::VarUInt,
    serial::PacketWrite,
};

/// Status result and slot updates for an individual item stack request.
#[derive(Debug, Clone)]
pub struct ItemStackResponseInfo {
    // TODO: proper enum
    /// Status code of the response (`0` = Success, `1` = Error).
    pub result: u8, // 0 = SUCCESS, 1 = ERROR
    /// Request ID matching the client's `ItemStackRequest`.
    pub client_request_id: VarInt,
    /// Container slot updates applied as a consequence of the request.
    pub containers: Vec<ItemStackResponseContainerInfo>,
}

impl PacketWrite for ItemStackResponseInfo {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.result.write(writer)?;
        self.client_request_id.write(writer)?;
        (!self.containers.is_empty()).write(writer)?;
        if !self.containers.is_empty() {
            VarUInt(self.containers.len() as u32).write(writer)?;
            for info in &self.containers {
                info.write(writer)?;
            }
        }
        Ok(())
    }
}
