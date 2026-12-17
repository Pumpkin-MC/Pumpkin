use crate::{bedrock::types::GameRule, serial::PacketWrite};

/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/game-rules-changed-packet-data/
#[derive(PacketWrite)]
pub struct GameRulesChangedPacketData {
    rules_list: Vec<GameRule>,
}

impl From<Vec<GameRule>> for GameRulesChangedPacketData {
    fn from(value: Vec<GameRule>) -> Self {
        GameRulesChangedPacketData { rules_list: value }
    }
}
