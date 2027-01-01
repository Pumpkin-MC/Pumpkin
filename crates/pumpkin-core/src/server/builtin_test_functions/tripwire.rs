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
use pumpkin_world::world::BlockFlags;

use super::redstone_parity::rotated;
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

/// Builds wall, hook, wire, wire, hook, wall and returns the hooks and the wires.
async fn build_tripwire_line(
    test: &GameTestContext,
) -> GameTestResult<([BlockPos; 2], [BlockPos; 2])> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let hooks = [BlockPos::new(1, 1, 2), BlockPos::new(4, 1, 2)];
    let wires = [BlockPos::new(2, 1, 2), BlockPos::new(3, 1, 2)];

    test.set_block_default(&BlockPos::new(0, 1, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 1, 2), &Block::STONE)
        .await?;

    for (pos, facing) in hooks
        .into_iter()
        .zip([HorizontalFacing::East, HorizontalFacing::West])
    {
        let mut props = TripwireHookLikeProperties::default(&Block::TRIPWIRE_HOOK);
        props.facing = facing;
        let hook = rotated(test, props.to_state_id(&Block::TRIPWIRE_HOOK)).await?;
        test.set_block(&pos, hook).await?;
    }

    let mut wire_props = TripwireLikeProperties::default(&Block::TRIPWIRE);
    wire_props.east = true;
    wire_props.west = true;
    let wire_state = rotated(test, wire_props.to_state_id(&Block::TRIPWIRE)).await?;
    for wire in &wires {
        test.set_block(wire, wire_state).await?;
    }
    Ok((hooks, wires))
}

async fn hook_at(test: &GameTestContext, pos: &BlockPos) -> TripwireHookLikeProperties {
    TripwireHookLikeProperties::from_state_id(test.block_state_id(pos).await)
}

async fn assert_attached(test: &GameTestContext, hooks: [BlockPos; 2]) -> GameTestResult<()> {
    let attached =
        hook_at(test, &hooks[0]).await.attached && hook_at(test, &hooks[1]).await.attached;
    test.assert_true(attached, "Expected both tripwire hooks to be attached")
}

pub(super) async fn test_tripwire_hook_removal_detaches_partner(
    test: GameTestContext,
) -> GameTestResult<()> {
    let (hooks, wires) = build_tripwire_line(&test).await?;
    let [west_hook, east_hook] = hooks;

    test.start_sequence()
        .then_wait_until(move |test| async move { assert_attached(&test, hooks).await })
        .then_execute(
            move |test| async move { test.set_block_default(&west_hook, &Block::AIR).await },
        )
        .then_execute_after(1, move |test| async move {
            let east = hook_at(&test, &east_hook).await;
            test.assert_true(
                !east.attached && !east.powered,
                "Expected the remaining hook to be detached and unpowered",
            )?;
            // Vanilla returns before rewriting the wires when the hook itself was removed.
            for wire in &wires {
                let wire = TripwireLikeProperties::from_state_id(test.block_state_id(wire).await);
                test.assert_true(wire.attached, "Expected the wires to stay attached")?;
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_tripwire_broken_string_trips_hooks(
    test: GameTestContext,
) -> GameTestResult<()> {
    let (hooks, [wire, _]) = build_tripwire_line(&test).await?;

    test.start_sequence()
        .then_wait_until(move |test| async move { assert_attached(&test, hooks).await })
        .then_execute(move |test| async move {
            let player = test
                .spawn_simulated_player("Breaker", Vector3::new(2.5, 1.0, 3.5), GameMode::Survival)
                .await?;
            player.break_block(&test.absolute_pos(&wire))?;
            test.assert_true(
                test.block_state_id(&wire).await == Block::AIR.default_state.id,
                "Expected the broken string to be gone",
            )?;
            for pos in &hooks {
                test.assert_true(
                    hook_at(&test, pos).await.powered,
                    "Expected breaking the string to power the hooks",
                )?;
            }
            Ok(())
        })
        .then_wait_until(move |test| async move {
            for pos in &hooks {
                let hook = hook_at(&test, pos).await;
                test.assert_true(
                    !hook.attached && !hook.powered,
                    "Expected the hooks to detach after the pulse",
                )?;
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_tripwire_shears_cut_does_not_trip_hooks(
    test: GameTestContext,
) -> GameTestResult<()> {
    let (hooks, wires) = build_tripwire_line(&test).await?;
    let [wire, _] = wires;

    test.start_sequence()
        .then_wait_until(move |test| async move { assert_attached(&test, hooks).await })
        .then_execute(move |test| async move {
            let shearer = test
                .spawn_simulated_player("Shearer", Vector3::new(2.5, 1.0, 3.5), GameMode::Survival)
                .await?;
            shearer.set_held_item(Hand::Right, ItemStack::new(1, &Item::SHEARS))?;
            let world = server_world(&test)?;
            // Unconnected wires, as after `/setblock ... strict`: the disarm reconnects them.
            for pos in wires {
                let state_id = test.block_state_id(&pos).await;
                let mut props = TripwireLikeProperties::from_state_id(state_id);
                (props.north, props.east, props.south, props.west) = (false, false, false, false);
                world.set_block_state(
                    &test.absolute_pos(&pos),
                    props.to_state_id(&Block::TRIPWIRE),
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            }
            // Mines like a real player, which rechecks the state after the disarm.
            let player = world
                .get_player_by_id(shearer.entity_id())
                .ok_or_else(|| test.fail("Shearer is missing"))?;
            player.break_block(&world, &test.absolute_pos(&wire));
            test.assert_true(
                test.block_state_id(&wire).await == Block::AIR.default_state.id,
                "Expected the cut string to be gone",
            )?;
            for pos in &hooks {
                let hook = hook_at(&test, pos).await;
                test.assert_true(
                    !hook.attached && !hook.powered,
                    "Expected the hooks to detach without a pulse",
                )?;
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}
