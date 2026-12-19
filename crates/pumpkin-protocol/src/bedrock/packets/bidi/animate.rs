// Last verified for v2169

use pumpkin_macros::packet;

use crate::{
    bedrock::{
        enum_as_str::EnumAsStr,
        types::{ActorSwingSource, AnimateAction},
    },
    codec::var_ulong::VarULong,
    serial::{PacketRead, PacketWrite},
};

/// Plays animations (arm swing, critical strike particles, waking up) on an actor.
#[derive(Debug, PacketRead, PacketWrite)]
#[packet(44)]
pub struct BAnimate {
    /// Type of animation to display.
    pub action: AnimateAction,
    /// Runtime entity ID of the target actor.
    pub target_actor_runtime_id: VarULong,
    /// Floating point payload (used for rowing animation angles).
    pub data: f32,
    /// Source context that triggered an arm swing.
    pub swing_source: Option<EnumAsStr<ActorSwingSource>>,
    /// Hand used for the animation (0: main hand, 1: off hand).
    pub hand: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animate_uses_cereal_swing_source_encoding() {
        let packet = BAnimate {
            action: AnimateAction::SwingArm,
            target_actor_runtime_id: VarULong(42),
            data: 0.0,
            swing_source: Some(ActorSwingSource::Attack.into()),
            hand: 0,
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        assert_eq!(encoded, b"\x01\x2a\0\0\0\0\x01\x06attack\0");

        let decoded = BAnimate::read(&mut encoded.as_slice()).unwrap();
        assert_eq!(decoded.action, AnimateAction::SwingArm);
        assert_eq!(decoded.target_actor_runtime_id, VarULong(42));
        assert_eq!(decoded.data, 0.0);
        assert_eq!(decoded.swing_source, Some(ActorSwingSource::Attack.into()));
        assert_eq!(decoded.hand, 0);
    }

    #[test]
    fn animate_omits_absent_swing_source_value() {
        let packet = BAnimate {
            action: AnimateAction::NoAction,
            target_actor_runtime_id: VarULong(1),
            data: 0.0,
            swing_source: None,
            hand: 0,
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        assert_eq!(encoded, [0, 1, 0, 0, 0, 0, 0, 0]);
    }
}
