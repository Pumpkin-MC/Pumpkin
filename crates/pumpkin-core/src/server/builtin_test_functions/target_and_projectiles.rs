use pumpkin_data::{
    Block,
    block_properties::{
        DispenserLikeProperties, EastRedstone, Facing, NorthRedstone, RedstoneWireLikeProperties,
        SouthRedstone, TargetProperties, WestRedstone,
    },
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

pub(super) async fn test_target_block_projectile_hit(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    let wire_pos = BlockPos::new(2, 1, 1);
    let target_pos = BlockPos::new(2, 1, 2);
    let dispenser_pos = BlockPos::new(2, 1, 3);
    let power_pos = BlockPos::new(1, 1, 3);

    let mut wire_props = RedstoneWireLikeProperties::default(&Block::REDSTONE_WIRE);
    wire_props.north = NorthRedstone::Side;
    wire_props.south = SouthRedstone::Side;
    wire_props.east = EastRedstone::None;
    wire_props.west = WestRedstone::None;
    test.set_block(&wire_pos, wire_props.to_state_id(&Block::REDSTONE_WIRE))
        .await?;
    test.set_block_default(&target_pos, &Block::TARGET).await?;

    let mut dispenser_props = DispenserLikeProperties::default(&Block::DISPENSER);
    dispenser_props.facing = Facing::North;
    test.set_block(
        &dispenser_pos,
        dispenser_props.to_state_id(&Block::DISPENSER),
    )
    .await?;
    test.set_container_item(&dispenser_pos, 0, "minecraft:snowball", 1)
        .await?;

    test.set_block_default(&power_pos, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            let target_state = test.block_state_id(&target_pos).await;
            let target_props = TargetProperties::from_state_id(target_state);
            test.assert_true(
                target_props.power > 0,
                "expected target block power > 0 after snowball impact",
            )?;

            let wire_state = test.block_state_id(&wire_pos).await;
            let wire_props = RedstoneWireLikeProperties::from_state_id(wire_state);
            test.assert_true(
                wire_props.power > 0,
                "expected redstone wire adjacent to hit target block to be powered (> 0)",
            )
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            let target_state = test.block_state_id(&target_pos).await;
            let target_props = TargetProperties::from_state_id(target_state);
            test.assert_true(
                target_props.power == 0,
                format!(
                    "expected target block power to reset to 0 after scheduled tick, found {}",
                    target_props.power
                ),
            )?;

            let wire_state = test.block_state_id(&wire_pos).await;
            let wire_props = RedstoneWireLikeProperties::from_state_id(wire_state);
            test.assert_true(
                wire_props.power == 0,
                format!(
                    "expected redstone wire to de-energize to 0 after target reset, found {}",
                    wire_props.power
                ),
            )
        })
        .then_succeed();
    Ok(())
}

/// An arrow stuck in a block that is broken falls and sticks in the block below it.
pub(super) async fn test_arrow_falls_onto_block_below(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let support_pos = BlockPos::new(2, 2, 2);
    test.set_block_default(&support_pos, &Block::STONE).await?;
    test.spawn_entity("minecraft:arrow", Vector3::new(2.5, 3.2, 2.5))
        .await?;

    test.start_sequence()
        .then_idle(20)
        .then_execute(move |test| async move {
            test.assert_entity_present_in_box(
                "minecraft:arrow",
                BlockPos::new(0, 3, 0),
                BlockPos::new(5, 4, 5),
            )
            .await?;
            test.set_air(&support_pos).await
        })
        .then_idle(40)
        .then_execute(|test| async move {
            test.assert_entity_present_in_box(
                "minecraft:arrow",
                BlockPos::new(0, 1, 0),
                BlockPos::new(5, 2, 5),
            )
            .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_shulker_bullet_damage_and_levitation(
    helper: GameTestContext,
) -> GameTestResult<()> {
    helper.set_dimensions(5, 5, 5).await?;
    helper.build_floor(5, 5, &Block::STONE).await?;
    let origin = BlockPos::new(2, 1, 2);
    helper
        .execute_command(
            &origin,
            r#"summon minecraft:cow ~ ~ ~ {NoAI:1b,NoGravity:1b,Tags:["shulker_bullet_target"]}"#,
        )
        .await?;
    helper
        .execute_command(
            &origin,
            "summon minecraft:shulker_bullet ~ ~2 ~ {NoGravity:1b,Motion:[0.0d,-0.5d,0.0d]}",
        )
        .await?;
    let immune_origin = BlockPos::new(3, 1, 2);
    helper
        .execute_command(
            &immune_origin,
            r#"summon minecraft:cow ~ ~ ~ {NoAI:1b,NoGravity:1b,Invulnerable:1b,Tags:["shulker_bullet_immune_target"],active_effects:[{id:"minecraft:speed",duration:200,show_icon:1b}]}"#,
        )
        .await?;
    helper
        .execute_command(
            &immune_origin,
            "summon minecraft:shulker_bullet ~ ~2 ~ {NoGravity:1b,Motion:[0.0d,-0.5d,0.0d]}",
        )
        .await?;
    helper
        .start_sequence()
        .then_idle(4)
        .then_execute(move |helper| async move {
            let health = helper
                .execute_command(&origin, "data get entity @e[type=minecraft:cow,tag=shulker_bullet_target,distance=..2,limit=1] Health")
                .await?;
            helper.assert_true(health == 6, "shulker bullet must deal four damage")?;
            let levitation = helper
                .execute_command(&origin, r#"execute if data entity @e[type=minecraft:cow,tag=shulker_bullet_target,distance=..2,limit=1] active_effects[{id:"minecraft:levitation"}]"#)
                .await?;
            helper.assert_true(levitation == 1, "shulker bullet must apply levitation after damage")?;
            let immune_health = helper
                .execute_command(&immune_origin, "data get entity @e[type=minecraft:cow,tag=shulker_bullet_immune_target,distance=..2,limit=1] Health")
                .await?;
            helper.assert_true(immune_health == 10, "invulnerability must reject shulker bullet damage")?;
            let effect_count = helper
                .execute_command(&immune_origin, "data get entity @e[type=minecraft:cow,tag=shulker_bullet_immune_target,distance=..2,limit=1] active_effects")
                .await?;
            helper.assert_true(effect_count == 1, "rejected damage must not add an effect")?;
            let speed = helper
                .execute_command(&immune_origin, r#"execute if data entity @e[type=minecraft:cow,tag=shulker_bullet_immune_target,distance=..2,limit=1] active_effects[{id:"minecraft:speed"}]"#)
                .await?;
            helper.assert_true(speed == 1, "rejected damage must preserve the existing effect")
        })
        .then_succeed();
    Ok(())
}

/// A lingering cloud waits out its `WaitTime`, then gives what is inside it its effect.
pub(super) async fn test_lingering_cloud_applies_effect_after_waiting(
    helper: GameTestContext,
) -> GameTestResult<()> {
    helper.set_dimensions(5, 5, 5).await?;
    helper.build_floor(5, 5, &Block::STONE).await?;
    let origin = BlockPos::new(2, 1, 2);
    helper
        .execute_command(
            &origin,
            r#"summon minecraft:cow ~ ~ ~ {NoAI:1b,NoGravity:1b,Invulnerable:1b,Tags:["lingering_cloud_target"]}"#,
        )
        .await?;
    helper
        .execute_command(
            &origin,
            r#"summon minecraft:area_effect_cloud ~ ~ ~ {Radius:2.0f,Duration:200,WaitTime:10,potion_contents:{custom_effects:[{id:"minecraft:speed",duration:200}]}}"#,
        )
        .await?;
    let has_speed = r#"execute if data entity @e[type=minecraft:cow,tag=lingering_cloud_target,distance=..2,limit=1] active_effects[{id:"minecraft:speed"}]"#;
    helper
        .start_sequence()
        .then_idle(4)
        .then_execute(move |helper| async move {
            let health = helper
                .execute_command(&origin, "data get entity @e[type=minecraft:cow,tag=lingering_cloud_target,distance=..2,limit=1] Health")
                .await?;
            helper.assert_true(health == 10, "the cow must stand in the cloud")?;
            // A path matching nothing fails the command: no effect yet.
            let speed = helper
                .execute_command(&origin, has_speed)
                .await
                .unwrap_or(0);
            helper.assert_true(
                speed == 0,
                "the cloud must not apply its effect while waiting",
            )
        })
        .then_wait_until(move |helper| async move {
            let speed = helper.execute_command(&origin, has_speed).await?;
            helper.assert_true(
                speed == 1,
                "the cloud must apply its effect once it is active",
            )
        })
        .then_succeed();
    Ok(())
}
