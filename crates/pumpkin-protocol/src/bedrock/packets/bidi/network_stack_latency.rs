// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::{PacketRead, PacketWrite};

/// Bidirectional. The server sends `from_server = true`, then the client echoes it. A client
/// may also send `from_server = false` as its own ping, which the server echoes.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/network-stack-latency-packet/>
#[derive(Debug, Clone, Copy, PacketRead, PacketWrite)]
#[packet(115)]
pub struct BNetworkStackLatency {
    pub creation_time: u64,
    pub is_from_server: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::Packet;
    use crate::serial::{PacketRead, PacketWrite};

    #[test]
    fn packet_id_is_ping() {
        assert_eq!(BNetworkStackLatency::PACKET_ID, 115);
    }

    #[test]
    fn round_trips() {
        let packet = BNetworkStackLatency {
            creation_time: 1_700_000_000_000_000,
            is_from_server: true,
        };
        let mut buf = Vec::new();
        packet.write(&mut buf).unwrap();
        let decoded = BNetworkStackLatency::read(&mut buf.as_slice()).unwrap();
        assert_eq!(decoded.creation_time, packet.creation_time);
        assert!(decoded.is_from_server);
    }
}
