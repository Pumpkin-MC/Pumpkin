/* This file is generated. Do not edit manually. */
use crate::BlockId;
impl BlockId {
    pub const INFESTED_BLOCKS: &'static [Self] = &[
        Self::INFESTED_CHISELED_STONE_BRICKS,
        Self::INFESTED_COBBLESTONE,
        Self::INFESTED_CRACKED_STONE_BRICKS,
        Self::INFESTED_DEEPSLATE,
        Self::INFESTED_MOSSY_STONE_BRICKS,
        Self::INFESTED_STONE,
        Self::INFESTED_STONE_BRICKS,
    ];
    #[must_use]
    pub const fn infested_by_host(self) -> Option<Self> {
        match self {
            Self::CHISELED_STONE_BRICKS => Some(Self::INFESTED_CHISELED_STONE_BRICKS),
            Self::COBBLESTONE => Some(Self::INFESTED_COBBLESTONE),
            Self::CRACKED_STONE_BRICKS => Some(Self::INFESTED_CRACKED_STONE_BRICKS),
            Self::DEEPSLATE => Some(Self::INFESTED_DEEPSLATE),
            Self::MOSSY_STONE_BRICKS => Some(Self::INFESTED_MOSSY_STONE_BRICKS),
            Self::STONE => Some(Self::INFESTED_STONE),
            Self::STONE_BRICKS => Some(Self::INFESTED_STONE_BRICKS),
            _ => None,
        }
    }
    #[must_use]
    pub const fn host_by_infested(self) -> Option<Self> {
        match self {
            Self::INFESTED_CHISELED_STONE_BRICKS => Some(Self::CHISELED_STONE_BRICKS),
            Self::INFESTED_COBBLESTONE => Some(Self::COBBLESTONE),
            Self::INFESTED_CRACKED_STONE_BRICKS => Some(Self::CRACKED_STONE_BRICKS),
            Self::INFESTED_DEEPSLATE => Some(Self::DEEPSLATE),
            Self::INFESTED_MOSSY_STONE_BRICKS => Some(Self::MOSSY_STONE_BRICKS),
            Self::INFESTED_STONE => Some(Self::STONE),
            Self::INFESTED_STONE_BRICKS => Some(Self::STONE_BRICKS),
            _ => None,
        }
    }
}
