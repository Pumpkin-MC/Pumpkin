use pumpkin_macros::packet;

use crate::serial::PacketWrite;

/// Matchmaking state reported to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(u8)]
pub enum MatchmakingState {
    Idle = 0,
    Matchmaking = 1,
    MatchFound = 2,
    Canceled = 3,
    PlayerLeftParty = 4,
    PlayerLeftServer = 5,
    ServerShutdown = 6,
    TimedOut = 7,
    RequeueAsParty = 8,
}

/// Optional details regarding the matchmaking transition.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct MatchmakingStateOptions {
    /// Name of the party member that caused the transition.
    pub triggering_player_name: Option<String>,
    /// Whether the receiving player caused the transition.
    pub triggered_by_local_player: Option<bool>,
}

/// Sent by the server to inform the client of matchmaking status.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
#[packet(353)]
pub struct CMatchmakingState {
    pub state: MatchmakingState,
    pub destination_name: String,
    pub options: Option<MatchmakingStateOptions>,
}
