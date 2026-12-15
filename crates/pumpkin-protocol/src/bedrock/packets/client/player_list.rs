use crate::{
    codec::{var_long::VarLong, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};
use pumpkin_macros::packet;
use std::io::{Error, Write};
use uuid::Uuid;

use super::common::BuildPlatform;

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

#[cfg(test)]
mod tests {
    use super::{DEFAULT_SKIN_GEOMETRY, SLIM_SKIN_RESOURCE_PATCH, Skin, WIDE_SKIN_RESOURCE_PATCH};

    #[test]
    fn skip_skin_respects_nested_lengths_and_rejects_truncation() -> std::io::Result<()> {
        use super::*;
        let mut skin = Skin::steve();
        skin.animations.push(SkinAnimation {
            image_width: 1,
            image_height: 1,
            image_data: vec![0; 4],
            animation_type: 1,
            frames: 2.0,
            expression_type: 0,
        });
        skin.persona_pieces.push(PersonaPiece {
            piece_id: "hat".into(),
            piece_type: 1,
            pack_id: Uuid::nil(),
            is_default: false,
            product_id: "sample".into(),
        });
        skin.piece_tint_colors.push(PieceTintColor {
            piece_type: "persona_hand".into(),
            colors: [1, 2, 3, 4],
        });
        let mut bytes = Vec::new();
        skin.write(&mut bytes)?;
        assert!(Skin::skip(&mut &bytes[..bytes.len() - 1]).is_none());
        let next = Uuid::from_u128(42);
        next.write(&mut bytes)?;
        let mut data = bytes.as_slice();
        assert!(Skin::skip(&mut data).is_some());
        assert_eq!(data, next.as_bytes());
        Ok(())
    }

    #[test]
    fn fallback_skin_contains_the_geometry_it_references() {
        let skin = Skin::steve();

        assert_eq!(skin.resource_patch, WIDE_SKIN_RESOURCE_PATCH);
        assert_eq!(skin.geometry_data, DEFAULT_SKIN_GEOMETRY);
        assert!(
            String::from_utf8_lossy(&skin.geometry_data)
                .contains(r#""identifier":"geometry.humanoid.custom""#)
        );
        assert!(skin.override_appearance);
        assert!(skin.is_trusted);
    }

    #[test]
    fn slim_fallback_skin_references_the_slim_geometry() {
        let mut skin = Skin::steve();
        skin.set_slim(true);

        assert_eq!(skin.arm_size, "slim");
        assert_eq!(skin.resource_patch, SLIM_SKIN_RESOURCE_PATCH);
        assert!(
            String::from_utf8_lossy(&skin.geometry_data)
                .contains(r#""identifier":"geometry.humanoid.customSlim""#)
        );
    }
}
