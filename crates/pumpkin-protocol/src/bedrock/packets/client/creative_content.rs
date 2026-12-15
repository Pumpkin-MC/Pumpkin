use std::io::{Error, Write};

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{CreativeGroupInfoPayload, CreativeItemEntryPayload},
    codec::var_uint::VarUInt,
    serial::PacketWrite,
};

/// Sent by the server to populate the creative inventory menu with item categories, groups, and items.
#[packet(145)]
pub struct CCreativeContent<'a> {
    /// Creative tab groups with category icons and display names.
    pub groups: &'a [CreativeGroupInfoPayload],
    /// Individual creative item stack entries.
    pub entries: &'a [CreativeItemEntryPayload],
}

impl PacketWrite for CCreativeContent<'_> {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.groups.len() as u32).write(writer)?;
        for group in self.groups {
            group.write(writer)?;
        }

        VarUInt(self.entries.len() as u32).write(writer)?;
        for entry in self.entries {
            entry.write(writer)?;
        }
        Ok(())
    }
}
