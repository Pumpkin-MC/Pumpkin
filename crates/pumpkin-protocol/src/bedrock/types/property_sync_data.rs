use std::io::{Error, Write};

use crate::{VarInt, codec::var_uint::VarUInt, serial::PacketWrite};

#[derive(Default)]
pub struct PropertySyncData {
    pub int_entries_list: std::collections::HashMap<u32, i32>,
    pub float_entries_list: std::collections::HashMap<u32, f32>,
}

impl PacketWrite for PropertySyncData {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.int_entries_list.len() as u32).write(writer)?;
        for (key, value) in &self.int_entries_list {
            VarUInt(*key).write(writer)?;
            VarInt(*value).write(writer)?;
        }

        VarUInt(self.float_entries_list.len() as u32).write(writer)?;
        for (key, value) in &self.float_entries_list {
            VarUInt(*key).write(writer)?;
            value.write(writer)?;
        }
        Ok(())
    }
}
