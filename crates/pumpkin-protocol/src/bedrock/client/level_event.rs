// Last verified for v2169

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{
    codec::var_int::VarInt,
    serial::{PacketRead, PacketWrite},
};

/// Broadcasts visual or auditory level-wide events, such as particles or block breaking.
#[derive(PacketRead, PacketWrite)]
#[packet(25)]
pub struct CLevelEvent {
    /// Identifier corresponding to the specific level event action.
    pub event_id: VarInt,
    /// World coordinates where the event originates or particle effect is centered.
    pub position: Vector3<f32>,
    /// Type-specific auxiliary parameter associated with the event (e.g. block runtime ID).
    pub data: VarInt,
}

/// Identifiers for common level-wide events and particle effects.
#[repr(i32)]
pub enum LevelEvent {
    // There are hundreds of these, adding only what we need for now
    /// Plays the block interaction click.
    SoundClick = 1000,
    /// Emits directional smoke at the target position.
    ParticlesShoot = 2000,
    /// Emits block break particles at the target position.
    ParticlesDestroyBlock = 2001,
    /// Initiates a block cracking animation.
    BlockStartBreak = 3600,
    /// Cancels or completes a block cracking animation.
    BlockStopBreak = 3601,
    /// Advances the crack stage of a block cracking animation.
    BlockUpdateBreak = 3602,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispenser_click_and_smoke_preserve_the_event_payload() -> std::io::Result<()> {
        let position = Vector3::new(8.5, 65.5, -2.5);
        for (event, id, data) in [
            (LevelEvent::SoundClick, 1000, 0),
            (LevelEvent::ParticlesShoot, 2000, 4),
        ] {
            let packet = CLevelEvent {
                event_id: VarInt(event as i32),
                position,
                data: VarInt(data),
            };
            let mut bytes = Vec::new();
            packet.write(&mut bytes)?;
            let mut payload = bytes.as_slice();
            let decoded = CLevelEvent::read(&mut payload)?;
            assert_eq!(decoded.event_id.0, id);
            assert_eq!(decoded.position, position);
            assert_eq!(decoded.data.0, data);
            assert!(payload.is_empty());
        }
        Ok(())
    }
}
