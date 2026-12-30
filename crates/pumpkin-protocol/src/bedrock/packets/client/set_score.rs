// Last verified for v2259

use crate::{
    bedrock::types::{ActorUniqueID, PlayerScoreboardId, ScoreboardId},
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
#[serial(
    varint,
    redundant_tag = ScorePacketEntryAction,
    redundant_as_str
)]
pub enum ScoreInfo {
    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/remove-score/>
    Remove {
        scoreboard_id: ScoreboardId,
        objective_name: Option<String>,
    },

    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/change-player-score/>
    ChangePlayer {
        scoreboard_id: ScoreboardId,
        objective_name: String,
        score_value: i32,
        player_unique_id: PlayerScoreboardId,
    },

    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/change-entity-score/>
    ChangeEntity {
        scoreboard_id: ScoreboardId,
        objective_name: String,
        score_value: i32,
        actor_id: ActorUniqueID,
    },

    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/change-fake-player-score/>
    ChangeFakePlayer {
        scoreboard_id: ScoreboardId,
        objective_name: String,
        score_value: i32,
        fake_player_name: String,
    },
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/score-packet-entry-action/>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScorePacketEntryAction {
    Remove,
    ChangePlayer,
    ChangeEntity,
    ChangeFakePlayer,
}

#[allow(clippy::to_string_trait_impl)]
impl ToString for ScorePacketEntryAction {
    fn to_string(&self) -> String {
        match self {
            Self::Remove => "remove",
            Self::ChangePlayer => "changeplayer",
            Self::ChangeEntity => "changeentity",
            Self::ChangeFakePlayer => "changefakeplayer",
        }
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::ScoreInfo;
    use crate::{bedrock::types::ScoreboardId, serial::PacketWrite};

    #[test]
    fn score_info_writes_switch_then_action_name() -> Result<(), std::io::Error> {
        let mut encoded = Vec::new();
        ScoreInfo::Remove {
            scoreboard_id: ScoreboardId(5),
            objective_name: None,
        }
        .write(&mut encoded)?;
        assert_eq!(encoded, b"\x00\x06remove\x0a\x00");

        let mut encoded = Vec::new();
        ScoreInfo::ChangeFakePlayer {
            scoreboard_id: ScoreboardId(1),
            objective_name: "o".into(),
            score_value: 2,
            fake_player_name: "n".into(),
        }
        .write(&mut encoded)?;
        assert_eq!(
            encoded,
            b"\x03\x10changefakeplayer\x02\x01o\x02\x00\x00\x00\x01n"
        );
        Ok(())
    }
}
