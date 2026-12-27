// Last verified for v2259

use std::io::{Error, Write};

use crate::{
    bedrock::{
        enum_as_str::EnumAsStr,
        types::{ActorUniqueID, PlayerScoreboardId, ScoreboardId},
    },
    serial::PacketWrite,
};
use pumpkin_macros::packet;

/// Updates or removes scoreboard entries displayed to the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-score-packet/>
#[derive(Debug, PacketWrite)]
#[packet(108)]
pub struct CSetScore {
    pub entries: Vec<ScoreInfo>,
}

/// Array element type of `Entries` field of `SetScorePacket`
///
/// `oneOf<RemoveScore, ChangePlayerScore, ChangeEntityScore, ChangeFakePlayerScore>`
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-score-packet/>
#[derive(Debug, Clone, PartialEq, Eq, PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum ScoreInfo {
    RemoveScore(RemoveScore),
    ChangePlayerScore(ChangePlayerScore),
    ChangeEntityScore(ChangeEntityScore),
    ChangeFakePlayerScore(ChangeFakePlayerScore),
}

impl From<RemoveScore> for ScoreInfo {
    fn from(value: RemoveScore) -> Self {
        Self::RemoveScore(value)
    }
}

impl From<ChangePlayerScore> for ScoreInfo {
    fn from(value: ChangePlayerScore) -> Self {
        Self::ChangePlayerScore(value)
    }
}

impl From<ChangeEntityScore> for ScoreInfo {
    fn from(value: ChangeEntityScore) -> Self {
        Self::ChangeEntityScore(value)
    }
}

impl From<ChangeFakePlayerScore> for ScoreInfo {
    fn from(value: ChangeFakePlayerScore) -> Self {
        Self::ChangeFakePlayerScore(value)
    }
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/score-packet-entry-action/>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScorePacketEntryAction {
    Remove,
    ChangePlayer,
    ChangeEntity,
    ChangeFakePlayer,
}

impl std::fmt::Display for ScorePacketEntryAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Remove => "remove",
            Self::ChangePlayer => "changeplayer",
            Self::ChangeEntity => "changeentity",
            Self::ChangeFakePlayer => "changefakeplayer",
        })
    }
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/remove-score/>
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveScore {
    // const ACTION: EnumAsStr<ScorePacketEntryAction> = ScorePacketEntryAction::Remove;
    pub scoreboard_id: ScoreboardId,
    pub objective_name: Option<String>,
}

impl PacketWrite for RemoveScore {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        // Manual impl required due to extra constant `Action` field
        // constant `Action`
        EnumAsStr::<_>::from(ScorePacketEntryAction::Remove).write(writer)?;

        self.scoreboard_id.write(writer)?;
        self.objective_name.write(writer)?;

        Ok(())
    }
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/change-player-score/>
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangePlayerScore {
    // const ACTION: EnumAsStr<ScorePacketEntryAction> = ScorePacketEntryAction::ChangePlayer;
    pub scoreboard_id: ScoreboardId,
    pub objective_name: String,
    pub score_value: i32,
    pub player_unique_id: PlayerScoreboardId,
}

impl PacketWrite for ChangePlayerScore {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        // Manual impl required due to extra constant `Action` field
        // constant `Action`
        EnumAsStr::<_>::from(ScorePacketEntryAction::ChangePlayer).write(writer)?;

        self.scoreboard_id.write(writer)?;
        self.objective_name.write(writer)?;
        self.score_value.write(writer)?;
        self.player_unique_id.write(writer)?;

        Ok(())
    }
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/change-entity-score/>
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeEntityScore {
    // const ACTION: EnumAsStr<ScorePacketEntryAction> = ScorePacketEntryAction::ChangeEntity;
    pub scoreboard_id: ScoreboardId,
    pub objective_name: String,
    pub score_value: i32,
    pub actor_id: ActorUniqueID,
}

impl PacketWrite for ChangeEntityScore {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        // Manual impl required due to extra constant `Action` field
        // constant `Action`
        EnumAsStr::<_>::from(ScorePacketEntryAction::ChangeEntity).write(writer)?;

        self.scoreboard_id.write(writer)?;
        self.objective_name.write(writer)?;
        self.score_value.write(writer)?;
        self.actor_id.write(writer)?;

        Ok(())
    }
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/change-fake-player-score/>
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeFakePlayerScore {
    // const ACTION: EnumAsStr<ScorePacketEntryAction> = ScorePacketEntryAction::ChangeFakePlayer;
    pub scoreboard_id: ScoreboardId,
    pub objective_name: String,
    pub score_value: i32,
    pub fake_player_name: String,
}

impl PacketWrite for ChangeFakePlayerScore {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        // Manual impl required due to extra constant `Action` field
        // constant `Action`
        EnumAsStr::<_>::from(ScorePacketEntryAction::ChangeFakePlayer).write(writer)?;

        self.scoreboard_id.write(writer)?;
        self.objective_name.write(writer)?;
        self.score_value.write(writer)?;
        self.fake_player_name.write(writer)?;

        Ok(())
    }
}

impl RemoveScore {
    #[must_use]
    pub const fn new(scoreboard_id: ScoreboardId, objective_name: Option<String>) -> Self {
        Self {
            scoreboard_id,
            objective_name,
        }
    }
}

impl ChangeFakePlayerScore {
    #[must_use]
    pub const fn new(
        scoreboard_id: ScoreboardId,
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
    use crate::{bedrock::types::ScoreboardId, serial::PacketWrite};

    #[test]
    fn score_info_writes_switch_then_action_name() -> Result<(), std::io::Error> {
        let mut encoded = Vec::new();
        ScoreInfo::from(RemoveScore::new(ScoreboardId(5), None)).write(&mut encoded)?;
        assert_eq!(encoded, b"\x00\x06remove\x0a\x00");

        let mut encoded = Vec::new();
        ScoreInfo::from(ChangeFakePlayerScore::new(
            ScoreboardId(1),
            "o".into(),
            2,
            "n".into(),
        ))
        .write(&mut encoded)?;
        assert_eq!(
            encoded,
            b"\x03\x10changefakeplayer\x02\x01o\x02\x00\x00\x00\x01n"
        );
        Ok(())
    }
}
