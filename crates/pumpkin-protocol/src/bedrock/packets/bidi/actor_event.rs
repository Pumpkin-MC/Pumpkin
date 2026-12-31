// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{
    bedrock::types::{ActorEventID, ActorRuntimeID},
    serial::{PacketRead, PacketWrite},
};

/// Transmits actor-specific animations, sounds, and state changes (such as hurt, taming, or eating).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/actor-event-packet/>
#[derive(Debug, PacketRead, PacketWrite)]
#[packet(27)]
pub struct BActorEvent {
    /// Runtime entity ID of the actor experiencing the event.
    pub target_runtime_id: ActorRuntimeID,
    /// Identifier of the specific actor event.
    pub event_id: ActorEventID,
    /// Event-specific integer payload data (e.g. particle color or sound data).
    #[serial(varint)]
    pub data: i32,
    /// Optional position where the event should be centered.
    pub fire_at_position: Option<Vector3<f32>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_event_round_trips_signed_data_and_runtime_id() {
        let bytes = b"\x019\x80\x80\x90\x11\0";
        let packet = BActorEvent::read(&mut bytes.as_slice()).unwrap();

        assert_eq!(packet.target_runtime_id.0, 1);
        assert_eq!(packet.event_id, ActorEventID::Feed);
        assert_eq!(packet.data, 17_956_864);
        assert_eq!(packet.fire_at_position, None);
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();
        assert_eq!(encoded, bytes);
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
