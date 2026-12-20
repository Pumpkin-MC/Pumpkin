// Last verified for v2259

use pumpkin_macros::{TryFromRepr, packet};

use crate::{
    bedrock::types::{ActorRuntimeID, PlayerInputTick},
    codec::var_int::VarInt,
    serial::PacketWrite,
};

/// Sent by the server to add, modify, or remove potion/status effects on an entity.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/mob-effect-packet/>
#[derive(PacketWrite)]
#[packet(28)]
pub struct CMobEffect {
    /// Runtime entity ID of the target actor.
    pub target_runtime_id: ActorRuntimeID,
    /// Effect action event (Add, Modify, or Remove).
    pub event_id: Event,
    /// Status effect type identifier.
    pub effect_id: VarInt,
    /// Amplifier/potency level of the effect (e.g. 0 for Speed I, 1 for Speed II).
    pub effect_amplifier: VarInt,
    /// Whether swirl particles should be displayed around the entity.
    pub show_particles: bool,
    /// Duration of the effect in ticks.
    pub effect_duration_ticks: VarInt,
    /// Simulation tick number for server authoritative syncing.
    pub tick: PlayerInputTick,
    /// Whether the effect is ambient (e.g. from a beacon).
    pub ambient: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite, TryFromRepr)]
#[repr(u8)]
pub enum Event {
    Invalid,
    Add,
    Update,
    Remove,
}

impl From<Event> for u8 {
    fn from(value: Event) -> Self {
        value as Self
    }
}
