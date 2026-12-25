// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::{
        enum_as_str::EnumAsStr,
        packets::client::CPlaySound,
        types::{AudioContentPlaybackType, SignedAudioContent},
    },
    serial::PacketWrite,
};

/// Sent by the server to instruct the client to play signed audio content.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/clientbound-play-audio-content-packet/>
#[derive(PacketWrite)]
#[packet(359)]
pub struct CPlayAudioContent {
    pub shared_metadata: SignedAudioContent,
    pub playback_content: SignedAudioContent,
    pub playback_type: EnumAsStr<AudioContentPlaybackType>,
    pub play_sound: CPlaySound,
}
