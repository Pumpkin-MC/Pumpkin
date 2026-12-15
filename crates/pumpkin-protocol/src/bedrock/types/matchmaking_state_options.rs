use crate::{VarInt, serial::PacketWrite};

/// Optional details regarding the matchmaking transition.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct MatchmakingStateOptions {
    pub triggering_player_net_id: String,
    pub result_code: VarInt,
    pub error_reason: String,
    pub estimated_wait_seconds: VarInt,
    pub match_id: String,
    pub session_id: String,
}
