// Last verified for v2169

use std::io::{Error, Read, Write};

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{
    codec::{var_int::VarInt, var_ulong::VarULong},
    serial::{PacketRead, PacketWrite},
};

/// Transmits actor-specific animations, sounds, and state changes (such as hurt, taming, or eating).
#[derive(Debug, PacketRead, PacketWrite)]
#[packet(27)]
pub struct SActorEvent {
    /// Runtime entity ID of the actor experiencing the event.
    pub target_runtime_id: VarULong,
    /// Identifier of the specific actor event.
    pub event_id: ActorEventID,
    /// Event-specific integer payload data (e.g. particle color or sound data).
    pub data: VarInt,
    /// Optional position where the event should be centered.
    pub fire_at_position: Option<Vector3<f32>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_feed_event() {
        let packet = SActorEvent::read(&mut b"\x019\x80\x80\x90\x11\0".as_slice()).unwrap();

        assert_eq!(packet.target_runtime_id, VarULong(1));
        assert_eq!(packet.event_id, ActorEventID::Feed);
        assert_eq!(packet.data, VarInt(17_956_864));
        assert_eq!(packet.fire_at_position, None);
    }

    #[test]
    fn feed_event_wire_value_is_bidirectional() {
        let mut encoded = Vec::new();
        ActorEventID::Feed.write(&mut encoded).unwrap();

        assert_eq!(encoded, [57]);
        assert_eq!(
            ActorEventID::read(&mut encoded.as_slice()).unwrap(),
            ActorEventID::Feed
        );
    }
}
