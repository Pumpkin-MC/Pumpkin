use pumpkin_data::{
    Block,
    block_properties::{HorizontalFacing, TripwireHookLikeProperties, TripwireLikeProperties},
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};

use crate::server::server_test_manager::server_world;

pub(super) async fn test_tripwire_entity_collision(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    let west_wall = BlockPos::new(0, 1, 2);
    let west_hook = BlockPos::new(1, 1, 2);
    let wire_pos = BlockPos::new(2, 1, 2);
    let east_hook = BlockPos::new(3, 1, 2);
    let east_wall = BlockPos::new(4, 1, 2);

    test.set_block_default(&west_wall, &Block::STONE).await?;
    test.set_block_default(&east_wall, &Block::STONE).await?;

    let mut west_hook_props = TripwireHookLikeProperties::default(&Block::TRIPWIRE_HOOK);
    west_hook_props.facing = HorizontalFacing::East;
    test.set_block(
        &west_hook,
        west_hook_props.to_state_id(&Block::TRIPWIRE_HOOK),
    )
    .await?;

    let mut east_hook_props = TripwireHookLikeProperties::default(&Block::TRIPWIRE_HOOK);
    east_hook_props.facing = HorizontalFacing::West;
    test.set_block(
        &east_hook,
        east_hook_props.to_state_id(&Block::TRIPWIRE_HOOK),
    )
    .await?;

    let mut wire_props = TripwireLikeProperties::default(&Block::TRIPWIRE);
    wire_props.east = true;
    wire_props.west = true;
    test.set_block(&wire_pos, wire_props.to_state_id(&Block::TRIPWIRE))
        .await?;

    test.spawn_entity("minecraft:armor_stand", Vector3::new(2.5, 1.0, 2.5))
        .await?;

    test.succeed_when(move |test| async move {
        let wire_state =
            TripwireLikeProperties::from_state_id(test.block_state_id(&wire_pos).await);
        let west_state =
            TripwireHookLikeProperties::from_state_id(test.block_state_id(&west_hook).await);
        let east_state =
            TripwireHookLikeProperties::from_state_id(test.block_state_id(&east_hook).await);
        test.assert_true(
            wire_state.powered && west_state.powered && east_state.powered,
            "Expected tripwire and both tripwire hooks to become powered on entity collision",
        )
    })?;
    Ok(())
}

pub(super) async fn test_tripwire_shears_durability(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    let wire = BlockPos::new(2, 1, 2);
    let shearer = test
        .spawn_simulated_player("Shearer", Vector3::new(1.5, 1.0, 3.5), GameMode::Survival)
        .await?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(shearer.entity_id())
        .ok_or_else(|| test.fail("Shearer is missing"))?;
    let position = test.absolute_pos(&wire);

    for (gamemode, expected_damage) in [(GameMode::Survival, 1), (GameMode::Creative, 0)] {
        shearer.set_gamemode(gamemode)?;
        shearer.set_held_item(Hand::Right, ItemStack::new(1, &Item::SHEARS))?;
        test.set_block_default(&wire, &Block::TRIPWIRE).await?;
        test.assert_true(
            player.break_block(&world, &position),
            "Breaking the tripwire failed",
        )?;
        let damage = shearer.held_item(Hand::Right).get_damage();
        test.assert_true(
            damage == expected_damage,
            format!(
                "{gamemode:?}: shears damage is {damage} after breaking tripwire, expected {expected_damage}"
            ),
        )?;
    }
    test.succeed();
    Ok(())
}
