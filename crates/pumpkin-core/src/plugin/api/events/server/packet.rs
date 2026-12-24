use bytes::Bytes;
use pumpkin_macros::{Event, cancellable};
use pumpkin_protocol::{ConnectionState, MAX_PACKET_DATA_SIZE, RawPacket};
use pumpkin_util::version::{BedrockMinecraftVersion, JavaMinecraftVersion};
use std::sync::Arc;

use crate::entity::player::Player;

#[cancellable]
#[derive(Event, Clone)]
pub struct PacketReceivedEvent {
    pub player: Arc<Player>,
    pub packet_id: i32,
    pub payload: Bytes,
    /// Handled right after this packet as if the client had sent them, even when it is cancelled.
    /// In the current format, as no event fires for them.
    /// At most [`MAX_EXTRA_RECEIVED_PACKETS`] packets of [`MAX_EXTRA_RECEIVED_BYTES`] together;
    /// more refuse the received packet and disconnect the client.
    pub extra_packets: Vec<(i32, Bytes)>,
}

impl PacketReceivedEvent {
    pub const fn new(player: Arc<Player>, packet_id: i32, payload: Bytes) -> Self {
        Self {
            player,
            packet_id,
            payload,
            extra_packets: Vec::new(),
            cancelled: false,
        }
    }
}

#[cancellable]
#[derive(Event, Clone)]
pub struct PacketSentEvent {
    pub player: Arc<Player>,
    pub packet_id: i32,
    pub payload: Bytes,
    pub packet: Arc<dyn std::any::Any + Send + Sync>,
    pub extra_packets: Vec<(i32, Bytes)>,
}

impl PacketSentEvent {
    pub fn new(
        player: Arc<Player>,
        packet_id: i32,
        payload: Bytes,
        packet: Arc<dyn std::any::Any + Send + Sync>,
    ) -> Self {
        Self {
            player,
            packet_id,
            payload,
            packet,
            extra_packets: Vec::new(),
            cancelled: false,
        }
    }

    /// For already serialized packets. `packet` is a placeholder (WIT needs one).
    pub fn new_raw(player: Arc<Player>, packet_id: i32, payload: Bytes) -> Self {
        struct RawPacket;
        Self::new(player, packet_id, payload, Arc::new(RawPacket))
    }
}

/// A Java packet from a client below `CURRENT_MC_VERSION` before play, in the client's format.
#[cancellable]
#[derive(Event, Clone)]
pub struct JavaConnectionPacketReceivedEvent {
    pub connection_id: u64,
    pub version: JavaMinecraftVersion,
    pub state: ConnectionState,
    pub packet_id: i32,
    pub payload: Bytes,
    /// Handled right after this packet as if the client had sent them, even when it is cancelled.
    /// In the current format, as no event fires for them.
    /// At most [`MAX_EXTRA_RECEIVED_PACKETS`] packets of [`MAX_EXTRA_RECEIVED_BYTES`] together;
    /// more refuse the received packet and disconnect the client.
    /// Dropped once a packet ends the login.
    pub extra_packets: Vec<(i32, Bytes)>,
}

impl JavaConnectionPacketReceivedEvent {
    pub const fn new(
        connection_id: u64,
        version: JavaMinecraftVersion,
        state: ConnectionState,
        packet_id: i32,
        payload: Bytes,
    ) -> Self {
        Self {
            connection_id,
            version,
            state,
            packet_id,
            payload,
            extra_packets: Vec::new(),
            cancelled: false,
        }
    }
}

/// A Java packet to a client below `CURRENT_MC_VERSION` before play, in the current format.
/// The login encryption request and response are in the 26.3 format, which has the RSA fields.
#[cancellable]
#[derive(Event, Clone)]
pub struct JavaConnectionPacketSentEvent {
    pub connection_id: u64,
    pub version: JavaMinecraftVersion,
    pub state: ConnectionState,
    pub packet_id: i32,
    pub payload: Bytes,
    pub extra_packets: Vec<(i32, Bytes)>,
}

impl JavaConnectionPacketSentEvent {
    pub const fn new(
        connection_id: u64,
        version: JavaMinecraftVersion,
        state: ConnectionState,
        packet_id: i32,
        payload: Bytes,
    ) -> Self {
        Self {
            connection_id,
            version,
            state,
            packet_id,
            payload,
            extra_packets: Vec::new(),
            cancelled: false,
        }
    }
}

/// A Bedrock packet from a client on a non-current protocol before play, in the client's format.
#[cancellable]
#[derive(Event, Clone)]
pub struct BedrockConnectionPacketReceivedEvent {
    pub connection_id: u64,
    pub protocol_version: u32,
    pub version: BedrockMinecraftVersion,
    pub packet_id: i32,
    pub payload: Bytes,
    /// Handled right after this packet as if the client had sent them, even when it is cancelled.
    /// In the current format, as no event fires for them.
    /// At most [`MAX_EXTRA_RECEIVED_PACKETS`] packets of [`MAX_EXTRA_RECEIVED_BYTES`] together;
    /// more refuse the received packet and disconnect the client.
    /// Dropped once a packet ends the login.
    pub extra_packets: Vec<(i32, Bytes)>,
}

impl BedrockConnectionPacketReceivedEvent {
    pub const fn new(
        connection_id: u64,
        protocol_version: u32,
        version: BedrockMinecraftVersion,
        packet_id: i32,
        payload: Bytes,
    ) -> Self {
        Self {
            connection_id,
            protocol_version,
            version,
            packet_id,
            payload,
            extra_packets: Vec::new(),
            cancelled: false,
        }
    }
}

/// A Bedrock packet to a client on a non-current protocol before play, in the current server format.
#[cancellable]
#[derive(Event, Clone)]
pub struct BedrockConnectionPacketSentEvent {
    pub connection_id: u64,
    pub protocol_version: u32,
    pub version: BedrockMinecraftVersion,
    pub packet_id: i32,
    pub payload: Bytes,
    pub extra_packets: Vec<(i32, Bytes)>,
}

impl BedrockConnectionPacketSentEvent {
    pub const fn new(
        connection_id: u64,
        protocol_version: u32,
        version: BedrockMinecraftVersion,
        packet_id: i32,
        payload: Bytes,
    ) -> Self {
        Self {
            connection_id,
            protocol_version,
            version,
            packet_id,
            payload,
            extra_packets: Vec::new(),
            cancelled: false,
        }
    }
}

/// Most packets one received packet may add. Vanilla handles one packet per received one; this
/// is what a player tick handles at most.
pub const MAX_EXTRA_RECEIVED_PACKETS: usize = 64;
/// Most bytes the packets added to one received packet may carry together: what one packet may
/// carry (vanilla `CompressionDecoder.MAXIMUM_UNCOMPRESSED_LENGTH`).
pub const MAX_EXTRA_RECEIVED_BYTES: usize = MAX_PACKET_DATA_SIZE;

/// Whether a packet of `len` bytes can still be added next to `extra_packets`.
#[must_use]
pub fn fits_extra_received_packet(extra_packets: &[(i32, Bytes)], len: usize) -> bool {
    let bytes: usize = extra_packets.iter().map(|(_, payload)| payload.len()).sum();
    extra_packets.len() < MAX_EXTRA_RECEIVED_PACKETS
        && bytes.saturating_add(len) <= MAX_EXTRA_RECEIVED_BYTES
}

/// What is left to handle of a received packet after its event: the packet itself unless it was
/// cancelled, then the extra ones.
/// `None` when the extra packets are over the limits: the received packet is refused as a whole,
/// as handling a part of a translated batch would leave the connection out of step.
pub(crate) fn packets_to_handle(
    packet: Option<RawPacket>,
    extra_packets: Vec<(i32, Bytes)>,
) -> Option<impl Iterator<Item = RawPacket> + Send> {
    let bytes: usize = extra_packets.iter().map(|(_, payload)| payload.len()).sum();
    if extra_packets.len() > MAX_EXTRA_RECEIVED_PACKETS || bytes > MAX_EXTRA_RECEIVED_BYTES {
        tracing::warn!(
            "Refused a received packet: plugins added {} packets of {bytes} bytes, more than {MAX_EXTRA_RECEIVED_PACKETS} packets or {MAX_EXTRA_RECEIVED_BYTES} bytes",
            extra_packets.len()
        );
        return None;
    }
    let extra_packets = extra_packets
        .into_iter()
        .map(|(id, payload)| RawPacket { id, payload });
    Some(packet.into_iter().chain(extra_packets))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_received_packets_are_limited_by_count_and_bytes() {
        let packets = |count| vec![(0, Bytes::new()); count];
        assert!(packets_to_handle(None, packets(MAX_EXTRA_RECEIVED_PACKETS)).is_some());
        assert!(packets_to_handle(None, packets(MAX_EXTRA_RECEIVED_PACKETS + 1)).is_none());
        assert!(fits_extra_received_packet(
            &packets(MAX_EXTRA_RECEIVED_PACKETS - 1),
            0
        ));
        assert!(!fits_extra_received_packet(
            &packets(MAX_EXTRA_RECEIVED_PACKETS),
            0
        ));

        let full = vec![(0, Bytes::from(vec![0; MAX_EXTRA_RECEIVED_BYTES]))];
        assert!(packets_to_handle(None, full.clone()).is_some());
        assert!(!fits_extra_received_packet(&full, 1));
        assert!(fits_extra_received_packet(&[], MAX_EXTRA_RECEIVED_BYTES));
        let over = vec![(0, Bytes::from(vec![0; MAX_EXTRA_RECEIVED_BYTES + 1]))];
        assert!(packets_to_handle(None, over).is_none());
    }
}
