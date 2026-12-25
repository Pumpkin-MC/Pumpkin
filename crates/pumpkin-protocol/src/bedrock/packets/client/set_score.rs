// Last verified for v2259

use std::io::{Error, Write};

use crate::{bedrock::types::ActorUniqueID, codec::var_uint::VarUInt, serial::PacketWrite};
use pumpkin_macros::packet;

/// Updates or removes scoreboard entries displayed to the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-score-packet/>
#[derive(Debug, PacketWrite)]
#[packet(108)]
pub struct CSetScore {
    pub entries: Vec<ScoreInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ScorePacketEntryAction {
    Remove = 0,
    ChangePlayer = 1,
    ChangeEntity = 2,
    ChangeFakePlayer = 3,
}

impl ScorePacketEntryAction {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Remove => "remove",
            Self::ChangePlayer => "changeplayer",
            Self::ChangeEntity => "changeentity",
            Self::ChangeFakePlayer => "changefakeplayer",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScoreInfo {
    Remove(RemoveScore),
    ChangePlayer(ChangePlayerScore),
    ChangeEntity(ChangeEntityScore),
    ChangeFakePlayer(ChangeFakePlayerScore),
}

impl ScoreInfo {
    #[must_use]
    pub const fn action(&self) -> ScorePacketEntryAction {
        match self {
            Self::Remove(_) => ScorePacketEntryAction::Remove,
            Self::ChangePlayer(_) => ScorePacketEntryAction::ChangePlayer,
            Self::ChangeEntity(_) => ScorePacketEntryAction::ChangeEntity,
            Self::ChangeFakePlayer(_) => ScorePacketEntryAction::ChangeFakePlayer,
        }
    }
}

impl PacketWrite for ScoreInfo {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        let action = self.action();
        VarUInt(action as u32).write(writer)?;
        action.name().write(writer)?;
        match self {
            Self::Remove(score) => score.write(writer),
            Self::ChangePlayer(score) => score.write(writer),
            Self::ChangeEntity(score) => score.write(writer),
            Self::ChangeFakePlayer(score) => score.write(writer),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct RemoveScore {
    #[serial(varint)]
    pub scoreboard_id: i64,
    pub objective_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct ChangePlayerScore {
    #[serial(varint)]
    pub scoreboard_id: i64,
    pub objective_name: String,
    pub score_value: i32,
    #[serial(varint)]
    pub player_unique_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct ChangeEntityScore {
    #[serial(varint)]
    pub scoreboard_id: i64,
    pub objective_name: String,
    pub score_value: i32,
    pub actor_id: ActorUniqueID,
}

#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
pub struct ChangeFakePlayerScore {
    #[serial(varint)]
    pub scoreboard_id: i64,
    pub objective_name: String,
    pub score_value: i32,
    pub fake_player_name: String,
}

impl RemoveScore {
    #[must_use]
    pub const fn new(scoreboard_id: i64, objective_name: Option<String>) -> Self {
        Self {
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
            scoreboard_id,
            objective_name,
            score_value,
            fake_player_name,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ChangeFakePlayerScore, RemoveScore, ScoreInfo};
    use crate::serial::PacketWrite;

    #[test]
    fn score_info_writes_switch_then_action_name() -> Result<(), std::io::Error> {
        let mut encoded = Vec::new();
        ScoreInfo::Remove(RemoveScore::new(5, None)).write(&mut encoded)?;
        assert_eq!(encoded, b"\x00\x06remove\x0a\x00");

        let mut encoded = Vec::new();
        ScoreInfo::ChangeFakePlayer(ChangeFakePlayerScore::new(1, "o".into(), 2, "n".into()))
            .write(&mut encoded)?;
        assert_eq!(
            encoded,
            b"\x03\x10changefakeplayer\x02\x01o\x02\x00\x00\x00\x01n"
        );
        Ok(())
    }
}
