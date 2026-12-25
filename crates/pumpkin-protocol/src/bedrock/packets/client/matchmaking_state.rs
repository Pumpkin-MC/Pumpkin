// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{MatchmakingState, MatchmakingStateOptions},
    serial::PacketWrite,
};

/// Sent by the server to inform the client of matchmaking status.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/clientbound-matchmaking-state-packet/>
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
#[packet(353)]
pub struct CMatchmakingState {
    pub state: MatchmakingState,
    #[serial(max_length = 100)]
    pub destination_name: String,
    pub options: Option<MatchmakingStateOptions>,
}
