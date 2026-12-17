use pumpkin_util::GameMode;

use crate::serial::PacketWrite;

/// Game mode identifier used in Bedrock protocol packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(i32)]
#[serial(varint)]
pub enum GameType {
    Unknown = -1,
    Survival = 0,
    Creative = 1,
    Adventure = 2,
    Default = 5,
    Spectator = 6,
    //WorldDefault = 0,
}

impl From<GameMode> for GameType {
    fn from(value: GameMode) -> Self {
        match value {
            GameMode::Survival => Self::Survival,
            GameMode::Creative => Self::Creative,
            GameMode::Adventure => Self::Adventure,
            GameMode::Spectator => Self::Spectator,
        }
    }
}
