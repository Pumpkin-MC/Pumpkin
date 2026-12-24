use pumpkin_data::{
    Block,
    block_properties::{
        Facing, HorizontalFacing, RepeaterLikeProperties, StickyPistonLikeProperties,
    },
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::position::BlockPos;

pub(super) async fn test_piston_and_sticky_piston(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 6).await?;
    test.build_floor(6, 6, &Block::STONE).await?;

    let piston_pos = BlockPos::new(1, 1, 1);
    let piston_front = BlockPos::new(2, 1, 1);
    let piston_pushed = BlockPos::new(3, 1, 1);
    let piston_power = BlockPos::new(1, 2, 1);

    let sticky_pos = BlockPos::new(1, 1, 4);
    let sticky_front = BlockPos::new(2, 1, 4);
    let sticky_pushed = BlockPos::new(3, 1, 4);
    let sticky_power = BlockPos::new(1, 2, 4);

    let mut piston_props = StickyPistonLikeProperties::default(&Block::PISTON);
    piston_props.facing = Facing::East;
    piston_props.extended = false;
    test.set_block(&piston_pos, piston_props.to_state_id(&Block::PISTON))
        .await?;
    test.set_block_default(&piston_front, &Block::GOLD_BLOCK)
        .await?;

    let mut sticky_props = StickyPistonLikeProperties::default(&Block::STICKY_PISTON);
    sticky_props.facing = Facing::East;
    sticky_props.extended = false;
    test.set_block(&sticky_pos, sticky_props.to_state_id(&Block::STICKY_PISTON))
        .await?;
    test.set_block_default(&sticky_front, &Block::DIAMOND_BLOCK)
        .await?;

    test.set_block_default(&piston_power, &Block::REDSTONE_BLOCK)
        .await?;
    test.set_block_default(&sticky_power, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_block_present(&piston_front, &Block::PISTON_HEAD)
                .await?;
            test.assert_block_present(&piston_pushed, &Block::GOLD_BLOCK)
                .await?;
            test.assert_block_present(&sticky_front, &Block::PISTON_HEAD)
                .await?;
            test.assert_block_present(&sticky_pushed, &Block::DIAMOND_BLOCK)
                .await?;

            test.set_block_default(&piston_power, &Block::AIR).await?;
            test.set_block_default(&sticky_power, &Block::AIR).await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_block_present(&piston_front, &Block::AIR)
                .await?;
            test.assert_block_present(&piston_pushed, &Block::GOLD_BLOCK)
                .await?;
            test.assert_block_present(&sticky_front, &Block::DIAMOND_BLOCK)
                .await?;
            test.assert_block_present(&sticky_pushed, &Block::AIR).await
        })
        .then_succeed();
    Ok(())
}

/// Block events queued by a scheduled tick run in that same tick: a piston depowered by a
/// repeater turning off has already started retracting when the tick ends.
pub(super) async fn test_piston_retracts_in_the_tick_its_repeater_turns_off(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 5).await?;
    test.build_floor(3, 5, &Block::STONE).await?;

    let input_pos = BlockPos::new(1, 1, 1);
    let repeater_pos = BlockPos::new(1, 1, 2);
    let piston_pos = BlockPos::new(1, 1, 3);
    let head_pos = BlockPos::new(2, 1, 3);

    // `set_block` turns positions with the test, the facing has to turn too.
    let rotation = test.placement().rotation();
    let mut repeater_props = RepeaterLikeProperties::default(&Block::REPEATER);
    repeater_props.facing = HorizontalFacing::North;
    repeater_props.powered = false;
    let repeater = test
        .world()
        .rotate_block_state(repeater_props.to_state_id(&Block::REPEATER), rotation)
        .await?;
    test.set_block(&repeater_pos, repeater).await?;
    let mut piston_props = StickyPistonLikeProperties::default(&Block::PISTON);
    piston_props.facing = Facing::East;
    piston_props.extended = false;
    let piston = test
        .world()
        .rotate_block_state(piston_props.to_state_id(&Block::PISTON), rotation)
        .await?;
    test.set_block(&piston_pos, piston).await?;

    test.on_each_tick(move |test| async move {
        let repeater = test.block_state_id(&repeater_pos).await;
        let piston = test.block_state_id(&piston_pos).await;
        let repeater_off = !RepeaterLikeProperties::from_state_id(repeater).powered;
        let still_extended = Block::from_state_id(piston) == &Block::PISTON
            && StickyPistonLikeProperties::from_state_id(piston).extended;
        if repeater_off && still_extended {
            return Err(test.fail_at(
                &piston_pos,
                "Piston had not started retracting in the tick its repeater turned off",
            ));
        }
        Ok(())
    });

    test.set_block_default(&input_pos, &Block::REDSTONE_BLOCK)
        .await?;
    test.start_sequence()
        .then_wait_until(move |test| async move {
            test.assert_block_present(&head_pos, &Block::PISTON_HEAD)
                .await
        })
        .then_execute(move |test| async move { test.set_air(&input_pos).await })
        .then_wait_until(move |test| async move {
            test.assert_block_present(&piston_pos, &Block::PISTON)
                .await?;
            test.assert_block_present(&head_pos, &Block::AIR).await
        })
        .then_succeed();
    Ok(())
}
