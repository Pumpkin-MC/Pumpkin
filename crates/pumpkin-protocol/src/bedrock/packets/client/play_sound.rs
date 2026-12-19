use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::{bedrock::types::SoundAttachOptions, serial::PacketWrite};

/// Sound playback options for signed audio content.
#[derive(Clone, Debug, PartialEq, PacketWrite)]
#[packet(86)]
pub struct CPlaySound {
    pub sound_name: String,
    pub position: BlockPos,
    pub volume: f32,
    pub pitch: f32,
    pub bypass_listener_range_check: bool,
    pub handle: Option<u64>,
    pub playback_position_seconds: Option<f32>,
    pub start_delay_seconds: Option<f32>,
    pub attach_options: Option<SoundAttachOptions>,
}
