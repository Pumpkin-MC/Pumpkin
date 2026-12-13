use pumpkin_data::{
    Block, BlockDirection, BlockStateId,
    block_properties::{Axis, DeepslateProperties},
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

const CELL: BlockPos = BlockPos::new(1, 1, 1);
const HORIZONTAL: DeepslateProperties = DeepslateProperties { axis: Axis::X };

async fn spawn_in_cell(test: &GameTestContext, wall: BlockStateId) -> GameTestResult<()> {
    test.set_dimensions(6, 3, 3).await?;
    for direction in BlockDirection::all() {
        test.set_block(&CELL.offset(direction.to_offset()), wall)
            .await?;
    }
    test.spawn_entity("minecraft:silverfish", Vector3::new(1.5, 1.0, 1.5))
        .await?;
    Ok(())
}

pub(super) async fn test_silverfish_merges_with_deepslate(
    test: GameTestContext,
) -> GameTestResult<()> {
    spawn_in_cell(&test, HORIZONTAL.to_state_id(&Block::DEEPSLATE)).await?;
    test.succeed_when(|test| async move {
        test.assert_entity_not_present("minecraft:silverfish")
            .await?;
        let mut infested = 0;
        for direction in BlockDirection::all() {
            let pos = CELL.offset(direction.to_offset());
            let state = test.block_state_id(&pos).await;
            if state == HORIZONTAL.to_state_id(&Block::INFESTED_DEEPSLATE) {
                infested += 1;
            } else {
                test.assert_true(
                    state == HORIZONTAL.to_state_id(&Block::DEEPSLATE),
                    "An adjacent deepslate block lost its axis",
                )?;
            }
        }
        test.assert_true(
            infested == 1,
            "Expected exactly one infested deepslate block",
        )
    })?;
    Ok(())
}

pub(super) async fn test_silverfish_wakes_friends(
    test: GameTestContext,
    mob_griefing: bool,
) -> GameTestResult<()> {
    spawn_in_cell(&test, Block::OAK_PLANKS.default_state.id).await?;
    // The scan crosses the test structure's border. Keep chunk generation outside the timed sequence.
    let center = test.absolute_pos(&CELL);
    test.world()
        .test_area_loaded_and_ticking(&center.add(-10, -5, -10), &center.add(11, 6, 11))
        .await;
    let nest = BlockPos::new(4, 1, 1);
    let infested = HORIZONTAL.to_state_id(&Block::INFESTED_DEEPSLATE);
    test.set_block_default(&nest.down(), &Block::OAK_PLANKS)
        .await?;
    test.set_block(&nest, infested).await?;
    test.execute_command(
        &CELL,
        "damage @e[type=silverfish,distance=..1,limit=1] 1 minecraft:generic",
    )
    .await?;

    test.start_sequence()
        .then_idle(30)
        .then_execute(move |test| async move {
            test.assert_block_state(&nest, infested).await?;
            let damage = if mob_griefing {
                test.spawn_entity("minecraft:cow", Vector3::new(3.5, 1.0, 1.5))
                    .await?;
                "damage @e[type=silverfish,distance=..1,limit=1] 1 minecraft:generic by @e[type=cow,distance=..4,limit=1]"
            } else {
                "damage @e[type=silverfish,distance=..1,limit=1] 1 minecraft:magic"
            };
            test.execute_command(&CELL, damage).await?;
            Ok(())
        })
        .then_execute_after(12, move |test| async move {
            test.assert_block_state(&nest, infested).await
        })
        .then_wait_until(move |test| async move {
            if mob_griefing {
                test.assert_block_present(&nest, &Block::AIR).await?;
                test.assert_entities_present("minecraft:silverfish", 2)
                    .await
            } else {
                test.assert_block_state(&nest, HORIZONTAL.to_state_id(&Block::DEEPSLATE))
                    .await?;
                test.assert_entities_present("minecraft:silverfish", 1)
                    .await
            }
        })
        .then_succeed();
    Ok(())
}
