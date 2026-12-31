// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::{
        enum_as_str::EnumAsStr,
        types::{ActorRuntimeID, ActorSwingSource, HandSlot},
    },
    serial::{PacketRead, PacketWrite},
};

/// Plays animations (arm swing, critical strike particles, waking up) on an actor.
///
/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/animate-packet/
#[derive(Debug, PacketRead, PacketWrite)]
#[packet(44)]
pub struct BAnimate {
    /// Type of animation to display.
    pub action: Action,
    /// Runtime entity ID of the target actor.
    pub target_actor_runtime_id: ActorRuntimeID,
    /// Floating point payload (used for rowing animation angles).
    pub data: f32,
    /// Source context that triggered an arm swing.
    pub swing_source: Option<EnumAsStr<ActorSwingSource>>,
    /// Hand used for the animation (0: main hand, 1: off hand).
    pub hand: HandSlot,
}

/// Animation action performed on an actor.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/animate-packet-payload-action/>
#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u8)]
pub enum Action {
    NoAction,
    /// Arm swinging animation.
    SwingArm,
    /// Waking up from bed animation.
    WakeUp = 3,
    /// Critical hit particle burst.
    CriticalHit,
    /// Magic critical hit sparkle burst.
    MagicCriticalHit,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animate_uses_cereal_swing_source_encoding() {
        let packet = BAnimate {
            action: Action::SwingArm,
            target_actor_runtime_id: ActorRuntimeID(42),
            data: 0.0,
            swing_source: Some(ActorSwingSource::Attack.into()),
            hand: HandSlot::Mainhand,
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        assert_eq!(encoded, b"\x01\x2a\0\0\0\0\x01\x06attack\0");

        let decoded = BAnimate::read(&mut encoded.as_slice()).unwrap();
        assert_eq!(decoded.action, Action::SwingArm);
        assert_eq!(decoded.target_actor_runtime_id.0, 42);
        assert_eq!(decoded.data, 0.0);
        assert_eq!(decoded.swing_source, Some(ActorSwingSource::Attack.into()));
        assert_eq!(decoded.hand, HandSlot::Mainhand);
    }

    #[test]
    fn animate_omits_absent_swing_source_value() {
        let packet = BAnimate {
            action: Action::NoAction,
            target_actor_runtime_id: ActorRuntimeID(1),
            data: 0.0,
            swing_source: None,
            hand: HandSlot::Mainhand,
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        assert_eq!(encoded, [0, 1, 0, 0, 0, 0, 0, 0]);
    }
}
