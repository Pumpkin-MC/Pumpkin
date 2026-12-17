// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{codec::var_int::VarInt, serial::PacketWrite};

/// Broadcasts visual or auditory level-wide events, such as particles or block breaking.
///
/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/level-event-packet/
#[derive(PacketWrite)]
#[packet(25)]
pub struct CLevelEvent {
    /// Identifier corresponding to the specific level event action.
    pub event_id: VarInt,
    /// World coordinates where the event originates or particle effect is centered.
    pub position: Vector3<f32>,
    /// Type-specific auxiliary parameter associated with the event (e.g. block runtime ID).
    pub data: VarInt,
}
