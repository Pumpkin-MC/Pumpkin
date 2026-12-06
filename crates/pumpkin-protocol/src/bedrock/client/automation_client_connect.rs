// Last verified for v2225

use pumpkin_macros::packet;

use crate::serial::PacketWrite;

/// Requests that the client connect to a WebSocket endpoint.
#[derive(PacketWrite)]
#[packet(95)]
pub struct CAutomationClientConnect<'a> {
    pub uri: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_the_length_prefixed_uri() -> std::io::Result<()> {
        let packet = CAutomationClientConnect {
            uri: "ws://localhost:8765",
        };
        let mut bytes = Vec::new();
        packet.write(&mut bytes)?;
        assert_eq!(bytes, b"\x13ws://localhost:8765");
        Ok(())
    }
}
