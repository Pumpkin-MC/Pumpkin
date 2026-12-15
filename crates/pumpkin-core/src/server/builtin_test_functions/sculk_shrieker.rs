use pumpkin_data::{Block, block_properties::SculkShriekerLikeProperties};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::position::BlockPos;

pub(super) async fn test_shrieker_vibration_and_duration(
    test: GameTestContext,
) -> GameTestResult<()> {
    use crate::{server::server_test_manager::server_world, world::game_event::GameEventContext};
    use pumpkin_data::game_event::GameEvent;
    use pumpkin_gametest::GameTestError;
    use pumpkin_util::{
        GameMode,
        math::{vector2::Vector2, vector3::Vector3},
    };

    test.set_dimensions(48, 4, 48).await?;
    test.set_block_default(&BlockPos::new(28, 0, 26), &Block::STONE)
        .await?;
    let position = BlockPos::new(24, 1, 24);
    test.set_block_default(&position, &Block::SCULK_SHRIEKER)
        .await?;
    let simulated = test
        .spawn_simulated_player(
            "ShriekerTester",
            Vector3::new(28.5, 1.0, 26.5),
            GameMode::Survival,
        )
        .await?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(simulated.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".into()))?;
    let absolute = test.absolute_pos(&position);
    let chunk = absolute.chunk_position();
    test.start_sequence()
        .then_wait_until(move |test| async move {
            let world = server_world(&test)?;
            let ready = {
                let active = world
                    .active_chunks
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (chunk.x - 1..=chunk.x + 1).all(|x| {
                    (chunk.y - 1..=chunk.y + 1).all(|z| {
                        let pos = Vector2::new(x, z);
                        active.contains(&pos) && world.level.is_chunk_loaded(&pos)
                    })
                })
            };
            test.assert_true(ready, "Waiting for the shrieker's neighboring chunks")
        })
        .then_execute(move |test| {
            let player = player.clone();
            async move {
                server_world(&test)?.emit_game_event_with_context(
                    GameEvent::SculkSensorTendrilsClicking.name(),
                    absolute.to_centered_f64().add_raw(4.0, 0.0, 0.0),
                    &GameEventContext {
                        source_entity: Some(player.as_ref()),
                    },
                );
                Ok(())
            }
        })
        .then_execute_after(1, move |test| async move {
            test.assert_true(
                !SculkShriekerLikeProperties::from_state_id(test.block_state_id(&position).await)
                    .shrieking,
                "The vibration arrived before its travel time elapsed",
            )
        })
        .then_wait_until(move |test| async move {
            test.assert_true(
                SculkShriekerLikeProperties::from_state_id(test.block_state_id(&position).await)
                    .shrieking,
                "Waiting for the player-attributed vibration",
            )
        })
        .then_execute_after(89, move |test| async move {
            test.assert_true(
                SculkShriekerLikeProperties::from_state_id(test.block_state_id(&position).await)
                    .shrieking,
                "The shriek stopped before 90 ticks",
            )
        })
        .then_execute_after(1, move |test| async move {
            test.assert_true(
                !SculkShriekerLikeProperties::from_state_id(test.block_state_id(&position).await)
                    .shrieking,
                "The shriek did not stop after 90 ticks",
            )
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_shrieker_preserves_placed_state(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    let position = BlockPos::new(1, 1, 1);
    let mut properties = SculkShriekerLikeProperties::default(&Block::SCULK_SHRIEKER);
    properties.shrieking = true;
    test.set_block(&position, properties.to_state_id(&Block::SCULK_SHRIEKER))
        .await?;
    test.assert_true(
        SculkShriekerLikeProperties::from_state_id(test.block_state_id(&position).await).shrieking,
        "Placing a shrieking block state must not reset it without a scheduled tick",
    )?;
    test.succeed();
    Ok(())
}
