// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::PacketRead;

/// Sent by the client to report malformed or unexpected packets received from the server.
#[derive(Debug, PacketRead)]
#[packet(156)]
pub struct SPacketViolationWarning {
    // TODO: enum PacketViolationType
    /// Violation category (e.g. unknown packet or malformed payload).
    #[serial(varint)]
    pub violation_type: i32,
    // TODO: enum PacketViolationSeverity
    /// Severity level of the violation (warning vs fatal).
    #[serial(varint)]
    pub violation_severity: i32,
    /// Packet ID that triggered the violation.
    #[serial(varint)]
    pub violation_packet_id: i32,
    /// Diagnostic description of the violation context.
    pub violation_context: String,
}
