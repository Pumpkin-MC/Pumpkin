use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, tag};

/// Check if a specific block can be replaced by fluid spreading.
#[must_use]
pub fn can_be_replaced(block: &Block) -> bool {
    // Waterloggable blocks and kelp/seagrass/tall seagrass can't be replaced by fluid spreading.
    if block.is_waterloggable()
        || block == &Block::KELP
        || block == &Block::KELP_PLANT
        || block == &Block::SEAGRASS
        || block == &Block::TALL_SEAGRASS
    {
        return false;
    }
    block.has_tag(&tag::Block::MINECRAFT_WASHED_AWAY_BY_FLUIDS)
}
