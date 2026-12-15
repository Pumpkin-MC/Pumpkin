use crate::{
    bedrock::types::{PlayerListEntry, Skin, skin::skip_bytes},
    codec::{var_long::VarLong, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};
use pumpkin_macros::packet;
use std::io::{Error, Write};
use uuid::Uuid;

/// Sent by the server to add or remove players from the in-game pause screen player list.
#[packet(63)]
pub struct CPlayerList {
    /// Action type (`ACTION_ADD` = 0 to add, `ACTION_REMOVE` = 1 to remove).
    pub action: u8,
    /// Player entries being added or removed.
    pub entries: Vec<PlayerListEntry>,
}

impl PacketWrite for CPlayerList {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarUInt(self.entries.len() as u32).write(writer)?;
        for entry in &self.entries {
            match self.action {
                Self::ACTION_ADD => {
                    VarUInt(1).write(writer)?;
                    Self::ACTION_ADD.write(writer)?;
                    entry.write(writer)?;
                }
                Self::ACTION_REMOVE => {
                    VarUInt(0).write(writer)?;
                    Self::ACTION_REMOVE.write(writer)?;
                    entry.uuid.write(writer)?;
                }
                _ => return Err(Error::other("Invalid PlayerList action")),
            }
        }
        Ok(())
    }
}

impl CPlayerList {
    pub const ACTION_ADD: u8 = 0;
    pub const ACTION_REMOVE: u8 = 1;

    /// Advances over one encoded list entry without allocating its skin or strings.
    pub fn read_entry_key(data: &mut &[u8]) -> Option<(u8, Uuid)> {
        let kind = VarUInt::read(data).ok()?.0;
        let action = u8::read(data).ok()?;
        let uuid = Uuid::read(data).ok()?;
        match (kind, action) {
            (0, Self::ACTION_REMOVE) => {}
            (1, Self::ACTION_ADD) => {
                VarLong::read(data).ok()?;
                for _ in 0..4 {
                    skip_bytes(data)?; // username, xuid, PlayFab ID, platform chat ID
                }
                i32::read(data).ok()?; // BuildPlatform
                Skin::skip(data)?;
                <[bool; 3]>::read(data).ok()?;
                u32::read(data).ok()?; // player color
            }
            _ => return None,
        }
        Some((action, uuid))
    }
}
