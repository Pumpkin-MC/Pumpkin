// Last verified for v2259

use pumpkin_macros::packet;
use std::borrow::Cow;

use crate::{
    bedrock::types::CommandOriginData,
    serial::{PacketRead, PacketReadSlice},
};

/// Sent by the client to request server-side execution of a slash command.
#[derive(Debug, PacketRead, PacketReadSlice)]
#[packet(77)]
pub struct SCommandRequest<'a> {
    /// Raw command line string (with leading slash).
    #[serial(max_length = 1000)]
    pub command: Cow<'a, str>,
    /// Origin context information identifying the command sender.
    pub origin: CommandOriginData<'a>,
    /// Whether the command originates from an internal engine subsystem.
    pub is_internal: bool,

    // TODO: enum CurrentCmdVersion
    /// Protocol command syntax version string.
    pub version: Cow<'a, str>,
}
