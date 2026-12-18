use pumpkin_data::Block;
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::position::BlockPos;

/// Regression test for <https://github.com/Pumpkin-MC/Pumpkin/issues/4478>.
///
/// Vanilla's `BaseFireBlock.onPlace` removes fire that cannot survive at the
/// placement position (no sturdy support below and no flammable neighbours).
/// Without the equivalent gate in `SoulFireBlock::placed`, soul fire placed on
/// an invalid position persists in the world and can reappear after being
/// extinguished, because the placement path never rejected it.
///
/// The test places soul fire directly at an invalid position (air above air
/// with no soul base below, i.e. not reachable through normal gameplay) and
/// asserts that the block placement gate rejects it: the position stays air
/// instead of holding soul fire.
pub(super) async fn test_soul_fire_cannot_be_placed_on_invalid_position(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    // (2, 2, 2): air above air with no soul base below, so vanilla removes
    // soul fire placed here.
    let invalid_pos = BlockPos::new(2, 2, 2);
    test.set_block_default(&invalid_pos, &Block::SOUL_FIRE)
        .await?;

    test.assert_block_not_present(&invalid_pos, &Block::SOUL_FIRE)
        .await?;
    test.assert_block_state(&invalid_pos, Block::AIR.default_state.id)
        .await?;

    test.succeed();
    Ok(())
}
