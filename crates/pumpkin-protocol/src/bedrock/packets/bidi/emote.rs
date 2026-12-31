// Last verified for v2259

use crate::{
    bedrock::types::ActorRuntimeID,
    serial::{PacketRead, PacketReadSlice, PacketWrite},
};
use pumpkin_macros::packet;
use std::borrow::Cow;

/// Flag indicating the emote was triggered server-side.
pub const EMOTE_FLAG_SERVER_SIDE: u8 = 1 << 0;
/// Flag indicating chat notifications for this emote should be suppressed.
pub const EMOTE_FLAG_MUTE_CHAT: u8 = 1 << 1;

/// Transmits player emote animations to the server and broadcasts them to nearby players.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/emote-packet/>
#[derive(Debug, PacketRead, PacketReadSlice, PacketWrite)]
#[packet(138)]
pub struct BEmote<'a> {
    /// Runtime entity ID of the emoting player.
    pub actor_runtime_id: ActorRuntimeID,
    /// UUID identifier string of the emote piece being performed.
    pub emote_id: Cow<'a, str>,
    /// Duration of the emote animation in ticks.
    #[serial(varint)]
    pub emote_length_ticks: u32,
    /// Xbox Live User ID of the player.
    pub xuid: Cow<'a, str>,
    /// Platform ID string of the player.
    pub platform_id: Cow<'a, str>,
    /// Bitflags modifying emote playback behavior (e.g. mute chat).
    pub flags: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emote_varints_match_for_stream_and_slice_readers() {
        let bytes = b"\x80\x80\x80\x80\x10\x01a\xac\x02\x00\x00\x01";
        for packet in [
            BEmote::read(&mut bytes.as_slice()).unwrap(),
            BEmote::read_slice(&mut bytes.as_slice()).unwrap(),
        ] {
            assert_eq!(packet.actor_runtime_id.0, 1u64 << 32);
            assert_eq!(packet.emote_length_ticks, 300);
            let mut encoded = Vec::new();
            packet.write(&mut encoded).unwrap();
            assert_eq!(encoded, bytes);
        }
    }
}
