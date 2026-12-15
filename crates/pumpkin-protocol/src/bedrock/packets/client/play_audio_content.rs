use pumpkin_macros::packet;

use crate::{bedrock::types::AudioContentSound, serial::PacketWrite};

/// Sent by the server to instruct the client to play signed audio content.
#[derive(Clone, Debug, PartialEq, PacketWrite)]
#[packet(331)]
pub struct CPlayAudioContent {
    pub shared_metadata: String,
    pub playback_content: String,
    pub playback_type: String,
    pub sound: AudioContentSound,
}
