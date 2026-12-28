use super::super::server_test_manager::server_world;
use pumpkin_data::{Block, block_properties::SculkCatalystLikeProperties, damage::DamageType};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
};

pub(super) async fn test_sculk_catalyst(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(9, 5, 9).await?;
    test.build_floor(9, 9, &Block::STONE).await?;
    let near = BlockPos::new(5, 1, 4);
    let far = BlockPos::new(1, 1, 4);
    for pos in [far, near] {
        test.set_block_default(&pos, &Block::SCULK_CATALYST).await?;
    }
    let player = test
        .spawn_simulated_player(
            "CatalystTester",
            Vector3::new(4.5, 1., 6.5),
            GameMode::Survival,
        )
        .await?;
    let mob = test
        .spawn_entity("minecraft:creeper", Vector3::new(4.5, 1., 4.5))
        .await?;
    mob.set_no_ai(true)?;
    let world = server_world(&test)?;
    let victim = world
        .get_entity_by_id(mob.entity_id())
        .ok_or_else(|| GameTestError::World("Missing creeper".into()))?;
    let killer = world
        .get_player_by_id(player.entity_id())
        .ok_or_else(|| GameTestError::World("Missing player".into()))?;
    victim.damage_with_context(
        &*victim,
        100.,
        DamageType::PLAYER_ATTACK,
        None,
        Some(&*killer),
        Some(&*killer),
    );
    test.assert_true(
        SculkCatalystLikeProperties::from_state_id(test.block_state_id(&near).await).bloom
            && !SculkCatalystLikeProperties::from_state_id(test.block_state_id(&far).await).bloom,
        "Only the closest catalyst should bloom",
    )?;
    test.assert_entity_not_present("minecraft:experience_orb")
        .await?;
    test.start_sequence()
        .then_execute_after(7, move |test| async move {
            test.assert_true(
                SculkCatalystLikeProperties::from_state_id(test.block_state_id(&near).await).bloom,
                "The bloom ended before eight ticks",
            )?;
            test.assert_true(
                test.block_state_id(&BlockPos::new(4, 0, 4))
                    .await
                    .to_block()
                    == &Block::SCULK,
                "The catalyst did not convert the stone under the creeper",
            )
        })
        .then_execute_after(1, move |test| async move {
            test.assert_true(
                !SculkCatalystLikeProperties::from_state_id(test.block_state_id(&near).await).bloom,
                "The bloom did not end after eight ticks",
            )
        })
        .then_succeed();
    Ok(())
}
