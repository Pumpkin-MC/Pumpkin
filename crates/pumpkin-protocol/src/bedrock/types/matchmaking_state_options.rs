use crate::serial::PacketWrite;

/// Optional details regarding the matchmaking transition.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct MatchmakingStateOptions {
    #[serial(max_length = 40)]
    pub triggering_player_name: Option<String>,
    pub triggered_by_local_player: Option<bool>,
}
