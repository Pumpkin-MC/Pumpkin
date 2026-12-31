// Last verified for v2259

use uuid::Uuid;

use crate::{
    bedrock::types::ActorRuntimeID,
    serial::{PacketRead, PacketWrite},
};
use pumpkin_macros::packet;

/// Sent by the client to provide the server with a list of all emotes unlocked and equipped by the player.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/emote-list-packet/>
#[derive(Debug, PacketRead, PacketWrite)]
#[packet(152)]
pub struct BEmoteList {
    /// Runtime entity ID of the player sending their emote inventory.
    pub runtime_id: ActorRuntimeID,
    /// List of emote piece UUIDs unlocked by the player.
    #[serial(max_items = 6)]
    pub emote_piece_ids: Vec<Uuid>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn emote_list_serialization() {
        let packet = BEmoteList {
            runtime_id: ActorRuntimeID(123),
            emote_piece_ids: vec![Uuid::new_v4(), Uuid::new_v4()],
        };

        let mut buf = Vec::new();
        packet.write(&mut buf).unwrap();

        let mut reader = Cursor::new(buf);
        let decoded = BEmoteList::read(&mut reader).unwrap();

        assert_eq!(packet.runtime_id, decoded.runtime_id);
        assert_eq!(packet.emote_piece_ids, decoded.emote_piece_ids);
    }
}
