use std::borrow::Cow;

use crate::{bedrock::types::ActorUniqueID, serial::PacketWrite};
use pumpkin_macros::packet;

/// Updates or removes scoreboard entries displayed to the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-score-packet/>
#[derive(Debug, PacketWrite)]
#[packet(108)]
pub struct CSetScore {
    pub entries: Vec<ScoreInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum ScoreInfo {
    Remove(RemoveScore) = 0,
    ChangePlayer(ChangePlayerScore) = 1,
    ChangeEntity(ChangeEntityScore) = 2,
    ChangeFakePlayer(ChangeFakePlayerScore) = 3,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct RemoveScore {
    pub action: Cow<'static, str>,
    #[serial(varint)]
    pub scoreboard_id: i64,
    #[serial(max_length = u32::MAX)]
    pub objective_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct ChangePlayerScore {
    pub action: Cow<'static, str>,
    #[serial(varint)]
    pub scoreboard_id: i64,
    #[serial(max_length = u32::MAX)]
    pub objective_name: String,
    pub score_value: i32,
    #[serial(varint)]
    pub player_unique_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct ChangeEntityScore {
    pub action: Cow<'static, str>,
    #[serial(varint)]
    pub scoreboard_id: i64,
    #[serial(max_length = u32::MAX)]
    pub objective_name: String,
    pub score_value: i32,
    pub actor_id: ActorUniqueID,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct ChangeFakePlayerScore {
    pub action: Cow<'static, str>,
    #[serial(varint)]
    pub scoreboard_id: i64,
    #[serial(max_length = u32::MAX)]
    pub objective_name: String,
    pub score_value: i32,
    #[serial(max_length = u32::MAX)]
    pub fake_player_name: String,
}

impl RemoveScore {
    #[must_use]
    pub const fn new(scoreboard_id: i64, objective_name: Option<String>) -> Self {
        Self {
            action: Cow::Borrowed("remove"),
            scoreboard_id,
            objective_name,
        }
    }
}

impl ChangeFakePlayerScore {
    #[must_use]
    pub const fn new(
        scoreboard_id: i64,
        objective_name: String,
        score_value: i32,
        fake_player_name: String,
    ) -> Self {
        Self {
            action: Cow::Borrowed("changefakeplayer"),
            scoreboard_id,
            objective_name,
            score_value,
            fake_player_name,
        }
    }
}
