use pumpkin_data::{Block, block_properties::BubbleColumnLikeProperties};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::position::BlockPos;

pub(super) async fn test_bubble_column_upward_and_downward(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    for x in 0..5 {
        for z in 0..5 {
            if x == 0 || x == 4 || z == 0 || z == 4 || x == 2 {
                test.set_block_default(&BlockPos::new(x, 1, z), &Block::STONE)
                    .await?;
            }
        }
    }

    let soul_sand_floor = BlockPos::new(1, 0, 2);
    let upward_col = BlockPos::new(1, 1, 2);
    let magma_floor = BlockPos::new(3, 0, 2);
    let downward_col = BlockPos::new(3, 1, 2);

    test.set_block_default(&soul_sand_floor, &Block::SOUL_SAND)
        .await?;
    test.set_block_default(&magma_floor, &Block::MAGMA_BLOCK)
        .await?;
    test.set_block_default(&upward_col, &Block::WATER).await?;
    test.set_block_default(&downward_col, &Block::WATER).await?;

    let expected_upward =
        BubbleColumnLikeProperties { drag: false }.to_state_id(&Block::BUBBLE_COLUMN);
    let expected_downward =
        BubbleColumnLikeProperties { drag: true }.to_state_id(&Block::BUBBLE_COLUMN);

    test.start_sequence()
        .then_idle(22)
        .then_execute(move |test| async move {
            test.assert_block_state(&upward_col, expected_upward)
                .await?;
            test.assert_block_state(&downward_col, expected_downward)
                .await?;
            test.set_block_default(&upward_col.up(), &Block::WATER)
                .await?;
            test.set_block_default(&magma_floor, &Block::STONE).await
        })
        .then_execute_after(5, move |test| async move {
            test.assert_block_state(&upward_col.up(), expected_upward)
                .await?;
            test.assert_block_present(&downward_col, &Block::WATER)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_bubble_column_forms_under_existing_water(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 7, 5).await?;
    test.build_floor(7, 5, &Block::STONE).await?;

    for y in 1..=4 {
        test.set_block_default(&BlockPos::new(1, y, 2), &Block::WATER)
            .await?;
        test.set_block_default(&BlockPos::new(3, y, 2), &Block::WATER)
            .await?;
    }

    let expected_upward =
        BubbleColumnLikeProperties { drag: false }.to_state_id(&Block::BUBBLE_COLUMN);
    let expected_downward =
        BubbleColumnLikeProperties { drag: true }.to_state_id(&Block::BUBBLE_COLUMN);

    test.start_sequence()
        // Place one support before the water is 20 ticks old and one after.
        .then_execute_after(10, |test| async move {
            test.set_block_default(&BlockPos::new(1, 0, 2), &Block::SOUL_SAND)
                .await
        })
        .then_execute_after(11, |test| async move {
            test.set_block_default(&BlockPos::new(3, 0, 2), &Block::MAGMA_BLOCK)
                .await
        })
        .then_execute_after(8, |test| async move {
            test.assert_block_present(&BlockPos::new(1, 1, 2), &Block::WATER)
                .await
        })
        .then_execute_after(1, move |test| async move {
            for y in 1..=4 {
                test.assert_block_state(&BlockPos::new(1, y, 2), expected_upward)
                    .await?;
            }
            Ok(())
        })
        .then_execute_after(11, move |test| async move {
            for y in 1..=4 {
                test.assert_block_state(&BlockPos::new(3, y, 2), expected_downward)
                    .await?;
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}
