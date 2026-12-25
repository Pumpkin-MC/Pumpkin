// Last verified for v2259

// use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::{
    VarInt,
    bedrock::types::{ServerSoundHandle, SoundAttachOptions},
    serial::PacketWrite,
};

/// Sound playback options for signed audio content.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/play-sound-packet/>
#[derive(Clone, Debug, PartialEq, PacketWrite)]
// Not a packet on master yet, only the sound of `CPlayAudioContent`.
// #[packet(86)]
pub struct CPlaySound {
    pub name: String,
    pub position: BlockPos,
    pub volume: f32,
    pub pitch: f32,
    pub loop_count: VarInt,
    pub bypass_listener_range_check: bool,
    pub server_sound_handle: Option<ServerSoundHandle>,
    pub playback_position_seconds: Option<f32>,
    pub start_delay_seconds: Option<f32>,
    pub attach_options: Option<SoundAttachOptions>,
}
