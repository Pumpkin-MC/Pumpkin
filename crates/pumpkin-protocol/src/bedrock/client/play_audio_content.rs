use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::{
    bedrock::enum_as_str::EnumAsStr,
    codec::{var_int::VarInt, var_ulong::VarULong},
    serial::PacketWrite,
};

/// How the client plays signed audio content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioContentPlaybackType {
    Music,
    Sound,
    ConcurrentMusic,
}

#[allow(clippy::to_string_trait_impl)]
impl ToString for AudioContentPlaybackType {
    fn to_string(&self) -> String {
        match self {
            Self::Music => "music",
            Self::Sound => "sound",
            Self::ConcurrentMusic => "concurrentmusic",
        }
        .into()
    }
}

/// Options to attach a playing sound to an entity so its position follows the entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
pub struct SoundAttachOptions {
    pub entity_runtime_id: VarULong,
}

/// Sound playback options for signed audio content.
#[derive(Clone, Debug, PartialEq, PacketWrite)]
pub struct AudioContentSound {
    pub sound_name: String,
    pub position: BlockPos,
    pub volume: f32,
    pub pitch: f32,
    pub loop_count: VarInt,
    pub bypass_listener_range_check: bool,
    pub handle: Option<u64>,
    pub playback_position_seconds: Option<f32>,
    pub start_delay_seconds: Option<f32>,
    pub attach_options: Option<SoundAttachOptions>,
}

/// Sent by the server to instruct the client to play signed audio content.
#[derive(Clone, Debug, PartialEq, PacketWrite)]
#[packet(359)]
pub struct CPlayAudioContent {
    pub shared_metadata: String,
    pub playback_content: String,
    pub playback_type: EnumAsStr<AudioContentPlaybackType>,
    pub sound: AudioContentSound,
}
