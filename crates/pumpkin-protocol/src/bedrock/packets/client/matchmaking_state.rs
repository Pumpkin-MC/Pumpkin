use pumpkin_macros::packet;

use crate::{bedrock::types::MatchmakingStateOptions, serial::PacketWrite};

/// Sent by the server to inform the client of matchmaking status.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
#[packet(328)]
pub struct CMatchmakingState {
    pub state: u8,
    pub destination_name: String,
    pub options: Option<MatchmakingStateOptions>,
}
