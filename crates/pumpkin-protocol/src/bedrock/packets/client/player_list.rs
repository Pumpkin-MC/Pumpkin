// Last verified for v2259

use crate::{
    bedrock::types::{ActorUniqueID, BuildPlatform, Color, Skin, skip_bytes},
    codec::var_uint::VarUInt,
    serial::{PacketRead, PacketWrite},
};
use pumpkin_macros::packet;

use uuid::Uuid;

/// Sent by the server to add or remove players from the in-game pause screen player list.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/player-list-packet/>
#[derive(PacketWrite)]
#[packet(63)]
pub struct CPlayerList {
    /// Player entries being added or removed.
    #[serial(max_items = 1000)]
    pub entries: Vec<Entry>,
}

/// Split type of the array elements in the `Entries` field of `PlayerListPacket`
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/player-list-packet/>
#[expect(
    clippy::large_enum_variant,
    reason = "short-lived packet entries; boxing would complicate construction"
)]
#[derive(PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum Entry {
    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/player-list-remove-entry/>
    Remove { action: Type, uuid: Uuid } = 0,

    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/player-list-add-entry/>
    Add {
        action: Type,
        uuid: Uuid,
        actor_unique_id: ActorUniqueID,
        player_name: String,
        xbl_xuid: String,
        playfab_id: String,
        platform_online_id: String,
        build_platform: BuildPlatform,
        serialized_skin: Skin,
        is_teacher: bool,
        is_host: bool,
        is_sub_client: bool,
        player_color: Color,
    } = 1,
}

impl CPlayerList {
    /// The action of the first entry. A packet only ever carries one kind.
    #[must_use]
    pub fn action(&self) -> Type {
        match self.entries.first() {
            Some(Entry::Remove { .. }) => Type::Remove,
            _ => Type::Add,
        }
    }
}

impl Entry {
    /// Advances over one encoded list entry without allocating its skin or strings.
    pub fn read_entry_key(data: &mut &[u8]) -> Option<(Type, Uuid)> {
        let discriminant = VarUInt::read(data).ok()?.0;
        let action = Type::read(data).ok()?;

        let uuid = Uuid::read(data).ok()?;
        match (discriminant, action) {
            (0, Type::Remove) => {}
            (1, Type::Add) => {
                ActorUniqueID::read(data).ok()?;
                for _ in 0..4 {
                    skip_bytes(data)?; // username, xuid, PlayFab ID, platform chat ID
                }
                BuildPlatform::read(data).ok()?; // BuildPlatform
                Skin::skip(data)?;
                <[bool; 3]>::read(data).ok()?;
                Color::read(data).ok()?; // player color
            }
            _ => return None,
        }
        Some((action, uuid))
    }
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/player-list-packet-type/>
#[derive(Debug, Copy, Clone, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u8)]
pub enum Type {
    Add,
    Remove,
}
