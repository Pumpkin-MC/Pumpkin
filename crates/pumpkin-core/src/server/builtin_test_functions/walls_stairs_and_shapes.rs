use crate::server::server_test_manager::server_world;
use pumpkin_data::{
    Block,
    block_properties::{
        CampfireLikeProperties, EastWall, Half, HorizontalFacing, NorthWall,
        SnowBrickWallLikeProperties, SouthWall, StairsShape, WestWall,
        WhiteWoolStairsLikeProperties,
    },
};
use pumpkin_gametest::{GameTestContext, GameTestResult, GameTestRotation};
use pumpkin_util::{GameMode, math::position::BlockPos, math::vector3::Vector3};

pub(super) async fn test_cobblestone_wall_connects_north_south_straight(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let n = BlockPos::new(2, 1, 1);
    let c = BlockPos::new(2, 1, 2);
    let s = BlockPos::new(2, 1, 3);
    test.set_block_default(&c, &Block::COBBLESTONE_WALL).await?;
    test.set_block_default(&n, &Block::COBBLESTONE_WALL).await?;
    test.set_block_default(&s, &Block::COBBLESTONE_WALL).await?;

    let props = SnowBrickWallLikeProperties::from_state_id(test.block_state_id(&c).await);
    test.assert_true(
        props.north == NorthWall::Low
            && props.south == SouthWall::Low
            && props.east == EastWall::None
            && props.west == WestWall::None
            && !props.up,
        "Expected straight N-S wall with up=false",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_cobblestone_wall_corner_raises_center_post(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let c = BlockPos::new(2, 1, 2);
    test.set_block_default(&c, &Block::COBBLESTONE_WALL).await?;
    test.set_block_default(&BlockPos::new(2, 1, 1), &Block::COBBLESTONE_WALL)
        .await?;
    test.set_block_default(&BlockPos::new(3, 1, 2), &Block::COBBLESTONE_WALL)
        .await?;

    let props = SnowBrickWallLikeProperties::from_state_id(test.block_state_id(&c).await);
    test.assert_true(
        props.north == NorthWall::Low && props.east == EastWall::Low && props.up,
        "Expected L-corner wall to raise center post (up=true)",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_cobblestone_wall_tall_side_under_full_block(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let c = BlockPos::new(2, 1, 2);
    test.set_block_default(&c, &Block::COBBLESTONE_WALL).await?;
    test.set_block_default(&BlockPos::new(2, 2, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(2, 1, 1), &Block::COBBLESTONE_WALL)
        .await?;

    let props = SnowBrickWallLikeProperties::from_state_id(test.block_state_id(&c).await);
    test.assert_true(
        props.north == NorthWall::Tall,
        "Expected wall side under full stone block to become Tall",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_wall_connects_to_iron_bars_and_glass_pane(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let wall = BlockPos::new(2, 1, 2);
    test.set_block_default(&wall, &Block::COBBLESTONE_WALL)
        .await?;
    test.set_block_default(&BlockPos::new(2, 1, 1), &Block::IRON_BARS)
        .await?;
    test.set_block_default(&BlockPos::new(3, 1, 2), &Block::GLASS_PANE)
        .await?;

    let props = SnowBrickWallLikeProperties::from_state_id(test.block_state_id(&wall).await);
    test.assert_true(
        props.north == NorthWall::Low && props.east == EastWall::Low,
        "Expected wall to connect to iron_bars and glass_pane",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_wall_connects_to_fence_gate(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let wall = BlockPos::new(2, 1, 2);
    let gate = BlockPos::new(3, 1, 2);
    test.set_block_default(&wall, &Block::COBBLESTONE_WALL)
        .await?;
    // Default oak_fence_gate faces North, so its axis runs West-East and connects to wall at (2,1,2)
    test.set_block_default(&gate, &Block::OAK_FENCE_GATE)
        .await?;

    let props = SnowBrickWallLikeProperties::from_state_id(test.block_state_id(&wall).await);
    test.assert_true(
        props.east == EastWall::Low,
        "Expected wall to connect to perpendicular fence_gate",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_stairs_inner_left_and_right_corner_shapes(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;
    let main = BlockPos::new(2, 1, 2);
    let front = BlockPos::new(2, 1, 3);

    let mut s_north = WhiteWoolStairsLikeProperties::default(&Block::OAK_STAIRS);
    s_north.facing = HorizontalFacing::North;
    s_north.half = Half::Bottom;
    s_north.shape = StairsShape::Straight;
    test.set_block(&main, s_north.to_state_id(&Block::OAK_STAIRS))
        .await?;

    let mut s_west = s_north;
    s_west.facing = HorizontalFacing::West;
    test.set_block(&front, s_west.to_state_id(&Block::OAK_STAIRS))
        .await?;

    let shape_left =
        WhiteWoolStairsLikeProperties::from_state_id(test.block_state_id(&main).await).shape;
    test.assert_true(
        shape_left == StairsShape::InnerLeft,
        format!("Expected InnerLeft stair shape, got {shape_left:?}"),
    )?;

    let mut s_east = s_north;
    s_east.facing = HorizontalFacing::East;
    test.set_block(&front, s_east.to_state_id(&Block::OAK_STAIRS))
        .await?;

    let shape_right =
        WhiteWoolStairsLikeProperties::from_state_id(test.block_state_id(&main).await).shape;
    test.assert_true(
        shape_right == StairsShape::InnerRight,
        format!("Expected InnerRight stair shape, got {shape_right:?}"),
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_stairs_outer_left_and_right_corner_shapes(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;
    let main = BlockPos::new(2, 1, 2);
    let back = BlockPos::new(2, 1, 1);

    let mut s_north = WhiteWoolStairsLikeProperties::default(&Block::OAK_STAIRS);
    s_north.facing = HorizontalFacing::North;
    s_north.half = Half::Bottom;
    s_north.shape = StairsShape::Straight;
    test.set_block(&main, s_north.to_state_id(&Block::OAK_STAIRS))
        .await?;

    let mut s_west = s_north;
    s_west.facing = HorizontalFacing::West;
    test.set_block(&back, s_west.to_state_id(&Block::OAK_STAIRS))
        .await?;

    let shape_left =
        WhiteWoolStairsLikeProperties::from_state_id(test.block_state_id(&main).await).shape;
    test.assert_true(
        shape_left == StairsShape::OuterLeft,
        format!("Expected OuterLeft stair shape, got {shape_left:?}"),
    )?;

    let mut s_east = s_north;
    s_east.facing = HorizontalFacing::East;
    test.set_block(&back, s_east.to_state_id(&Block::OAK_STAIRS))
        .await?;

    let shape_right =
        WhiteWoolStairsLikeProperties::from_state_id(test.block_state_id(&main).await).shape;
    test.assert_true(
        shape_right == StairsShape::OuterRight,
        format!("Expected OuterRight stair shape, got {shape_right:?}"),
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_stairs_revert_to_straight_when_neighbor_removed(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let main = BlockPos::new(2, 1, 2);
    let back = BlockPos::new(2, 1, 1);

    let mut s_north = WhiteWoolStairsLikeProperties::default(&Block::OAK_STAIRS);
    s_north.facing = HorizontalFacing::North;
    s_north.half = Half::Bottom;
    let mut s_west = s_north;
    s_west.facing = HorizontalFacing::West;

    test.set_block(&main, s_north.to_state_id(&Block::OAK_STAIRS))
        .await?;
    test.set_block(&back, s_west.to_state_id(&Block::OAK_STAIRS))
        .await?;
    test.set_block_default(&back, &Block::AIR).await?;

    let shape =
        WhiteWoolStairsLikeProperties::from_state_id(test.block_state_id(&main).await).shape;
    test.assert_true(
        shape == StairsShape::Straight,
        format!("Expected stair to revert to Straight after neighbor removal, got {shape:?}"),
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_dirt_path_turns_to_dirt_under_solid_block(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(4, 4, 4).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let path = BlockPos::new(1, 1, 1);
    let above = BlockPos::new(1, 2, 1);
    test.set_block_default(&path, &Block::DIRT_PATH).await?;
    // Honey is solid but inset, so the cow overlaps the path without touching the obstruction.
    let cow = test
        .spawn_entity("minecraft:cow", Vector3::new(2.4, 1.9375, 1.5))
        .await?;
    cow.set_no_ai(true)?;
    let cow_id = cow.entity_id();
    test.set_block_default(&above, &Block::HONEY_BLOCK).await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            test.assert_block_present(&path, &Block::DIRT).await?;
            let cow = server_world(&test)?
                .get_entity_by_id(cow_id)
                .ok_or_else(|| test.fail("Missing cow"))?;
            test.assert_true(
                cow.get_entity().pos.load() == test.absolute_vec(Vector3::new(2.4, 2.0, 1.5)),
                "The dirt path should lift the cow onto the dirt",
            )
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_farmland_turns_to_dirt_under_solid_block(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(4, 4, 4).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let farm = BlockPos::new(1, 1, 1);
    let above = BlockPos::new(1, 2, 1);
    test.set_block_default(&farm, &Block::FARMLAND).await?;
    let player = test
        .spawn_simulated_player(
            "Farmer",
            Vector3::new(2.25, 1.9375, 1.5),
            GameMode::Survival,
        )
        .await?;
    test.set_block_default(&above, &Block::HONEY_BLOCK).await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| {
            let player = player.clone();
            async move {
                test.assert_block_present(&farm, &Block::DIRT).await?;
                test.assert_true(
                    player.position() == test.absolute_vec(Vector3::new(2.25, 2.0, 1.5)),
                    "Farmland should lift the player onto the dirt",
                )
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_campfire_signal_fire_over_hay_block(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let base = BlockPos::new(1, 1, 1);
    let fire = BlockPos::new(1, 2, 1);
    test.set_block_default(&fire, &Block::CAMPFIRE).await?;
    test.set_block_default(&base, &Block::HAY_BLOCK).await?;

    let props = CampfireLikeProperties::from_state_id(test.block_state_id(&fire).await);
    test.assert_true(
        props.signal_fire,
        "Expected campfire above hay_block to set signal_fire=true",
    )?;

    test.set_block_default(&base, &Block::STONE).await?;
    let props_after = CampfireLikeProperties::from_state_id(test.block_state_id(&fire).await);
    test.assert_true(
        !props_after.signal_fire,
        "Expected campfire above stone to set signal_fire=false",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_campfire_waterlogged_extinguishes_lit(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(4, 4, 4).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let fire = BlockPos::new(1, 1, 1);
    let mut props = CampfireLikeProperties::default(&Block::CAMPFIRE);
    props.lit = true;
    props.waterlogged = true;
    test.set_block(&fire, props.to_state_id(&Block::CAMPFIRE))
        .await?;
    // Trigger neighbor shape update so waterlogged campfire extinguishes
    test.set_block_default(&BlockPos::new(2, 1, 1), &Block::STONE)
        .await?;

    let after = CampfireLikeProperties::from_state_id(test.block_state_id(&fire).await);
    test.assert_true(
        !after.lit,
        "Expected waterlogged campfire to extinguish lit=false on neighbor update",
    )?;
    test.succeed();
    Ok(())
}

/// MC-312844: honey is in `#wall_side_shape_override`, so the wall checks its full outline
/// instead of its smaller collision box and turns tall like under slime.
pub(super) async fn test_wall_under_honey_block_turns_tall(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let c = BlockPos::new(2, 1, 2);
    test.set_block_default(&BlockPos::new(1, 1, 2), &Block::COBBLESTONE_WALL)
        .await?;
    test.set_block_default(&c, &Block::COBBLESTONE_WALL).await?;
    test.set_block_default(&BlockPos::new(3, 1, 2), &Block::COBBLESTONE_WALL)
        .await?;
    test.set_block_default(&BlockPos::new(2, 2, 2), &Block::HONEY_BLOCK)
        .await?;

    // Back into test axes: the wall runs along the test's x axis at every rotation.
    let rotation = test.placement().rotation();
    let state = test
        .world()
        .rotate_block_state(
            test.block_state_id(&c).await,
            GameTestRotation::from_steps(-rotation.steps()),
        )
        .await?;
    let props = SnowBrickWallLikeProperties::from_state_id(state);
    test.assert_true(
        props.east == EastWall::Tall && props.west == WestWall::Tall,
        "Expected wall sides under a honey block to become Tall",
    )?;
    test.succeed();
    Ok(())
}
