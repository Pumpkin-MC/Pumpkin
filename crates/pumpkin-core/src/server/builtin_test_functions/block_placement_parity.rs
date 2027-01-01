//! Vanilla 26.4 block placement and block entity replacement, driven through
//! `BlockRegistry::place_block` and `World::set_block_state` as the game does.

use std::sync::Arc;

use pumpkin_data::block_properties::{
    ChestLikeProperties, Half, HorizontalFacing, OakTrapdoorLikeProperties, SlabType,
    SnowLikeProperties, WaterLikeProperties, WhiteWoolSlabLikeProperties,
};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, BlockDirection};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult, SimulatedPlayer};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::{GameMode, PermissionLvl};

use crate::block::BlockPlaceContext;
use crate::entity::player::Player;
use crate::server::Server;
use crate::server::server_test_manager::server_world;

/// Which face of the clicked block the placement uses, in test coordinates.
#[derive(Clone, Copy)]
enum Face {
    Up,
    Down,
    /// The side facing this neighbour of the clicked block.
    Towards(BlockPos),
}

struct Placer {
    server: Arc<Server>,
    player: Arc<Player>,
    simulated: Arc<dyn SimulatedPlayer>,
}

impl Placer {
    /// A creative operator in the corner, away from every placement target, so
    /// neither spawn protection nor the player's own hitbox gets in the way.
    async fn spawn(test: &GameTestContext) -> GameTestResult<Self> {
        let simulated = test
            .spawn_simulated_player("Placer", Vector3::new(0.5, 1.0, 0.5), GameMode::Creative)
            .await?;
        simulated.set_permission_level(PermissionLvl::Four)?;
        let world = server_world(test)?;
        let server = world
            .server
            .upgrade()
            .ok_or_else(|| GameTestError::World("Server stopped".to_string()))?;
        let player = world
            .get_player_by_id(simulated.entity_id())
            .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;
        Ok(Self {
            server,
            player,
            simulated,
        })
    }

    /// Places `block` like `ServerboundUseItemOnPacket` with the given click. Returns
    /// whether the server placed anything.
    fn place(
        &self,
        test: &GameTestContext,
        block: &'static Block,
        clicked: BlockPos,
        face: Face,
        cursor_y: f32,
    ) -> GameTestResult<bool> {
        let clicked_pos = test.absolute_pos(&clicked);
        let clicked_face = match face {
            Face::Up => BlockDirection::Up,
            Face::Down => BlockDirection::Down,
            Face::Towards(neighbour) => {
                let neighbour = test.absolute_pos(&neighbour);
                BlockDirection::all()
                    .into_iter()
                    .find(|direction| clicked_pos.offset(direction.to_offset()) == neighbour)
                    .ok_or_else(|| {
                        GameTestError::World(format!("{neighbour} is not next to {clicked_pos}"))
                    })?
            }
        };
        let context = BlockPlaceContext {
            clicked_pos,
            clicked_face,
            cursor_pos: Vector3::new(0.5, cursor_y, 0.5),
        };
        let item = Item::from_id(block.item_id)
            .ok_or_else(|| GameTestError::World(format!("{} has no item", block.name)))?;
        let placed = self.server.block_registry.place_block(
            &self.player,
            block,
            &self.server,
            &context,
            &ItemStack::new(1, item),
        );
        Ok(matches!(placed, Ok(Some(_))))
    }
}

/// The side the placement clicked, as a world facing (for `Face::Towards`).
fn absolute_facing(
    test: &GameTestContext,
    from: BlockPos,
    to: BlockPos,
) -> Option<HorizontalFacing> {
    let from = test.absolute_pos(&from);
    let to = test.absolute_pos(&to);
    BlockDirection::all()
        .into_iter()
        .find(|direction| from.offset(direction.to_offset()) == to)
        .and_then(|direction| direction.to_horizontal_facing())
}

async fn slab_type(test: &GameTestContext, pos: &BlockPos) -> Option<SlabType> {
    let state = test.block_state_id(pos).await;
    (Block::from_state_id(state) == &Block::SMOOTH_STONE_SLAB)
        .then(|| WhiteWoolSlabLikeProperties::from_state_id(state).r#type)
}

async fn snow_layers(test: &GameTestContext, pos: &BlockPos) -> Option<u8> {
    let state = test.block_state_id(pos).await;
    (Block::from_state_id(state) == &Block::SNOW)
        .then(|| SnowLikeProperties::from_state_id(state).layers)
}

fn snow(layers: u8) -> pumpkin_data::BlockStateId {
    let mut props = SnowLikeProperties::default(&Block::SNOW);
    props.layers = layers;
    props.to_state_id(&Block::SNOW)
}

/// Vanilla `SlabBlock.getStateForPlacement` and `SlabBlock.canBeReplaced`.
pub(super) async fn test_slab_placement_follows_the_click(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let placer = Placer::spawn(&test).await?;
    let slab = &Block::SMOOTH_STONE_SLAB;

    // The top face of a bottom slab merges into a double slab.
    let top = BlockPos::new(2, 1, 1);
    test.set_block_default(&top, slab).await?;
    placer.place(&test, slab, top, Face::Up, 0.5)?;
    test.assert_true(
        slab_type(&test, &top).await == Some(SlabType::Double),
        "A slab on top of a bottom slab did not become a double slab",
    )?;

    // The upper half of a bottom slab's side merges as well.
    let upper_side = BlockPos::new(2, 1, 3);
    let beside_upper = BlockPos::new(3, 1, 3);
    test.set_block_default(&upper_side, slab).await?;
    placer.place(&test, slab, upper_side, Face::Towards(beside_upper), 0.75)?;
    test.assert_true(
        slab_type(&test, &upper_side).await == Some(SlabType::Double)
            && test.block_state_id(&beside_upper).await == Block::AIR.default_state.id,
        "Clicking the upper side of a bottom slab did not merge it",
    )?;

    // The lower half of its side places a new bottom slab next to it.
    let lower_side = BlockPos::new(2, 1, 5);
    let beside_lower = BlockPos::new(3, 1, 5);
    test.set_block_default(&lower_side, slab).await?;
    placer.place(&test, slab, lower_side, Face::Towards(beside_lower), 0.25)?;
    test.assert_true(
        slab_type(&test, &lower_side).await == Some(SlabType::Bottom)
            && slab_type(&test, &beside_lower).await == Some(SlabType::Bottom),
        "Clicking the lower side of a bottom slab did not place a bottom slab beside it",
    )?;

    // The upper half of a full block's side gives a top slab.
    let stone = BlockPos::new(5, 1, 1);
    let beside_stone = BlockPos::new(5, 1, 2);
    test.set_block_default(&stone, &Block::STONE).await?;
    placer.place(&test, slab, stone, Face::Towards(beside_stone), 0.75)?;
    test.assert_true(
        slab_type(&test, &beside_stone).await == Some(SlabType::Top),
        "Clicking the upper side of a block did not place a top slab",
    )?;

    // The bottom face always gives a top slab.
    let ceiling = BlockPos::new(5, 3, 5);
    let under_ceiling = BlockPos::new(5, 2, 5);
    test.set_block_default(&ceiling, &Block::STONE).await?;
    placer.place(&test, slab, ceiling, Face::Down, 0.0)?;
    test.assert_true(
        slab_type(&test, &under_ceiling).await == Some(SlabType::Top),
        "Clicking the bottom face of a block did not place a top slab",
    )?;
    test.succeed();
    Ok(())
}

/// Vanilla `TrapDoorBlock.getStateForPlacement`: a side click faces the clicked side and
/// takes its half from the click height, a top click is bottom, a bottom click is top.
pub(super) async fn test_trapdoor_placement_follows_the_click(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let placer = Placer::spawn(&test).await?;
    let trapdoor = &Block::OAK_TRAPDOOR;
    let props_at = |pos: BlockPos| {
        let test = test.clone();
        async move {
            let state = test.block_state_id(&pos).await;
            (Block::from_state_id(state) == trapdoor)
                .then(|| OakTrapdoorLikeProperties::from_state_id(state))
        }
    };

    for (support, target, cursor_y, half) in [
        (
            BlockPos::new(2, 1, 1),
            BlockPos::new(3, 1, 1),
            0.8,
            Half::Top,
        ),
        (
            BlockPos::new(2, 1, 3),
            BlockPos::new(3, 1, 3),
            0.2,
            Half::Bottom,
        ),
    ] {
        test.set_block_default(&support, &Block::STONE).await?;
        placer.place(&test, trapdoor, support, Face::Towards(target), cursor_y)?;
        let props = props_at(target).await;
        test.assert_true(
            props.is_some_and(|props| {
                props.half == half && Some(props.facing) == absolute_facing(&test, support, target)
            }),
            "A side-clicked trapdoor did not face the clicked side with the clicked half",
        )?;
    }

    let floor = BlockPos::new(2, 0, 5);
    let on_floor = BlockPos::new(2, 1, 5);
    placer.place(&test, trapdoor, floor, Face::Up, 1.0)?;
    test.assert_true(
        props_at(on_floor)
            .await
            .is_some_and(|props| props.half == Half::Bottom),
        "A trapdoor placed on top of a block was not a bottom trapdoor",
    )?;

    let ceiling = BlockPos::new(5, 3, 5);
    let under_ceiling = BlockPos::new(5, 2, 5);
    test.set_block_default(&ceiling, &Block::STONE).await?;
    placer.place(&test, trapdoor, ceiling, Face::Down, 0.0)?;
    test.assert_true(
        props_at(under_ceiling)
            .await
            .is_some_and(|props| props.half == Half::Top),
        "A trapdoor placed under a block was not a top trapdoor",
    )?;
    test.succeed();
    Ok(())
}

/// Vanilla `BlockPlaceContext.replacingClickedOnBlock` with `SnowLayerBlock.canBeReplaced`
/// and replaceable plants.
pub(super) async fn test_placement_replaces_like_vanilla(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let placer = Placer::spawn(&test).await?;

    // Snow on the top face of a snow layer adds a layer.
    let stacked = BlockPos::new(2, 1, 1);
    test.set_block(&stacked, snow(1)).await?;
    placer.place(&test, &Block::SNOW, stacked, Face::Up, 0.125)?;
    test.assert_true(
        snow_layers(&test, &stacked).await == Some(2),
        "Snow on top of a snow layer did not add a layer",
    )?;

    // Snow on the side of a snow layer starts a new layer beside it.
    let side = BlockPos::new(2, 1, 3);
    let beside = BlockPos::new(3, 1, 3);
    test.set_block(&side, snow(1)).await?;
    placer.place(&test, &Block::SNOW, side, Face::Towards(beside), 0.1)?;
    test.assert_true(
        snow_layers(&test, &side).await == Some(1) && snow_layers(&test, &beside).await == Some(1),
        "Snow on the side of a snow layer did not start a new layer beside it",
    )?;

    // Another block replaces a single snow layer in place...
    let thin = BlockPos::new(2, 1, 5);
    test.set_block(&thin, snow(1)).await?;
    placer.place(&test, &Block::STONE, thin, Face::Up, 0.125)?;
    test.assert_block_present(&thin, &Block::STONE).await?;
    test.assert_block_present(&thin.up(), &Block::AIR).await?;

    // ...but goes on top of two layers.
    let thick = BlockPos::new(5, 1, 1);
    test.set_block(&thick, snow(2)).await?;
    placer.place(&test, &Block::STONE, thick, Face::Up, 0.25)?;
    test.assert_true(
        snow_layers(&test, &thick).await == Some(2),
        "Stone replaced two snow layers",
    )?;
    test.assert_block_present(&thick.up(), &Block::STONE)
        .await?;

    // Replaceable plants give way to the placed block.
    let grass = BlockPos::new(5, 1, 4);
    test.set_block_default(&grass.down(), &Block::GRASS_BLOCK)
        .await?;
    test.set_block_default(&grass, &Block::SHORT_GRASS).await?;
    placer.place(&test, &Block::STONE, grass, Face::Up, 0.5)?;
    test.assert_block_present(&grass, &Block::STONE).await?;

    // Conduits accept full flowing water as well as sources.
    for (x, level, waterlogged) in [(1, 0, true), (2, 7, false), (3, 8, true), (4, 15, true)] {
        let pos = BlockPos::new(x, 1, 6);
        test.set_block(
            &pos,
            WaterLikeProperties { level }.to_state_id(&Block::WATER),
        )
        .await?;
        placer.place(&test, &Block::CONDUIT, pos.down(), Face::Up, 1.0)?;
        test.assert_block_present(&pos, &Block::CONDUIT).await?;
        test.assert_true(
            test.block_state_id(&pos).await.is_waterlogged() == waterlogged,
            format!("Wrong conduit waterlogging at water level {level}"),
        )?;
    }

    // Heavy cores waterlog only in source water, never flowing water.
    for (x, level, waterlogged) in [(1, 0, true), (2, 7, false), (3, 8, false), (4, 15, false)] {
        let pos = BlockPos::new(x, 1, 5);
        test.set_block(
            &pos,
            WaterLikeProperties { level }.to_state_id(&Block::WATER),
        )
        .await?;
        placer.place(&test, &Block::HEAVY_CORE, pos.down(), Face::Up, 1.0)?;
        test.assert_block_present(&pos, &Block::HEAVY_CORE).await?;
        test.assert_true(
            test.block_state_id(&pos).await.is_waterlogged() == waterlogged,
            format!("Wrong heavy core waterlogging at water level {level}"),
        )?;
    }
    test.succeed();
    Ok(())
}

/// Entities with vanilla `blocksBuilding` stop a placement, items do not.
/// Spectators and adventure players cannot place at all.
pub(super) async fn test_placement_obstruction_and_game_modes(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let placer = Placer::spawn(&test).await?;

    for (entity, pos, blocks) in [
        ("minecraft:oak_boat", BlockPos::new(2, 1, 2), true),
        ("minecraft:minecart", BlockPos::new(4, 1, 2), true),
        ("minecraft:armor_stand", BlockPos::new(6, 1, 2), true),
        ("minecraft:item", BlockPos::new(2, 1, 5), false),
    ] {
        let center = Vector3::new(
            f64::from(pos.0.x) + 0.5,
            f64::from(pos.0.y),
            f64::from(pos.0.z) + 0.5,
        );
        if entity == "minecraft:item" {
            test.spawn_item("minecraft:diamond", 1, &pos).await?;
        } else {
            test.spawn_entity(entity, center).await?;
        }
        let placed = placer.place(&test, &Block::STONE, pos.down(), Face::Up, 1.0)?;
        test.assert_true(
            placed != blocks,
            format!("Placement next to {entity}: placed = {placed}"),
        )?;
    }

    for (mode, pos) in [
        (GameMode::Spectator, BlockPos::new(4, 1, 5)),
        (GameMode::Adventure, BlockPos::new(6, 1, 5)),
    ] {
        placer.simulated.set_gamemode(mode)?;
        let placed = placer.place(&test, &Block::STONE, pos.down(), Face::Up, 1.0)?;
        test.assert_true(!placed, format!("A {mode:?} player placed a block"))?;
        test.assert_block_present(&pos, &Block::AIR).await?;
    }
    placer.simulated.set_gamemode(GameMode::Creative)?;
    test.succeed();
    Ok(())
}

/// Changing the block drops container contents (not shulker boxes, not copper chest waxing);
/// changing only the state keeps them.
pub(super) async fn test_block_entity_replacement_side_effects(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(9, 3, 9).await?;
    test.build_floor(9, 9, &Block::STONE).await?;

    let filled = |block: &'static Block, pos: BlockPos| {
        let test = test.clone();
        async move {
            test.set_block_default(&pos, block).await?;
            test.set_container_item(&pos, 0, "minecraft:diamond", 5)
                .await
        }
    };

    // A different block drops the contents and starts empty.
    for (old, new, pos) in [
        (&Block::CHEST, &Block::TRAPPED_CHEST, BlockPos::new(1, 1, 1)),
        (&Block::COPPER_CHEST, &Block::CHEST, BlockPos::new(4, 1, 1)),
    ] {
        filled(old, pos).await?;
        test.set_block_default(&pos, new).await?;
        test.assert_container_empty(&pos).await?;
        test.assert_item_entity_count("minecraft:diamond", &pos, 0.5, 5)
            .await?;
    }

    // A state change of the same block keeps the entity.
    let turned = BlockPos::new(7, 1, 1);
    filled(&Block::CHEST, turned).await?;
    let mut chest = ChestLikeProperties::default(&Block::CHEST);
    chest.facing = HorizontalFacing::East;
    test.set_block(&turned, chest.to_state_id(&Block::CHEST))
        .await?;
    test.assert_container_contains_count(&turned, "minecraft:diamond", 5)
        .await?;
    test.assert_item_entity_not_present("minecraft:diamond", &turned, 0.5)
        .await?;

    // Shulker boxes keep their items out of the world.
    let shulker = BlockPos::new(1, 1, 5);
    filled(&Block::RED_SHULKER_BOX, shulker).await?;
    test.set_block_default(&shulker, &Block::BLUE_SHULKER_BOX)
        .await?;
    test.assert_container_empty(&shulker).await?;
    test.assert_item_entity_not_present("minecraft:diamond", &shulker, 0.5)
        .await?;

    // Waxing a copper chest keeps the entity.
    let waxed = BlockPos::new(4, 1, 5);
    filled(&Block::COPPER_CHEST, waxed).await?;
    test.set_block_default(&waxed, &Block::WAXED_COPPER_CHEST)
        .await?;
    test.assert_container_contains_count(&waxed, "minecraft:diamond", 5)
        .await?;
    test.assert_item_entity_not_present("minecraft:diamond", &waxed, 0.5)
        .await?;
    test.succeed();
    Ok(())
}

/// Vanilla `BrushableBlock.tick` drops suspicious blocks as falling blocks with
/// `disableDrop`, so they break on landing without an item. Sand lands as a block.
pub(super) async fn test_suspicious_blocks_break_when_they_land(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 6, 3).await?;
    test.build_floor(5, 3, &Block::STONE).await?;
    let suspicious = BlockPos::new(1, 5, 1);
    let sand = BlockPos::new(3, 5, 1);
    test.set_block_default(&suspicious, &Block::SUSPICIOUS_SAND)
        .await?;
    test.set_block_default(&sand, &Block::SAND).await?;

    test.start_sequence()
        .then_wait_until(move |test| async move {
            test.assert_block_present(&sand.down().down().down().down(), &Block::SAND)
                .await?;
            test.assert_entity_not_present("minecraft:falling_block")
                .await
        })
        .then_execute(move |test| async move {
            for y in 1..=5 {
                test.assert_block_not_present(
                    &BlockPos::new(suspicious.0.x, y, suspicious.0.z),
                    &Block::SUSPICIOUS_SAND,
                )
                .await?;
            }
            test.assert_item_entity_not_present(
                "minecraft:suspicious_sand",
                &suspicious.down(),
                4.0,
            )
            .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_banner_placement_and_drops(test: GameTestContext) -> GameTestResult<()> {
    use crate::entity::{EntityBase, mob::raider::create_ominous_banner};
    use pumpkin_data::block_properties::BannerProperties;
    use pumpkin_world::world::BlockFlags;

    test.set_dimensions(7, 4, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let placer = Placer::spawn(&test).await?;
    let world = server_world(&test)?;
    let center = BlockPos::new(3, 1, 3);
    let pos = test.absolute_pos(&center);
    let player = placer.player.get_entity();
    for rotation in 0..16 {
        player.set_rotation(f32::from(rotation) * 22.5 - 180.0, 0.0);
        placer.place(&test, &Block::RED_BANNER, center.down(), Face::Up, 1.0)?;
        let state = world.get_block_state_id(&pos);
        test.assert_true(
            state.to_block() == &Block::RED_BANNER
                && BannerProperties::from_state_id(state).rotation == rotation,
            format!("Wrong standing banner rotation at segment {rotation}"),
        )?;
        test.set_block_default(&center, &Block::AIR).await?;
    }

    // South has no support. The wall state on the east support must win before DOWN.
    player.set_rotation(0.0, 25.0);
    let support = pos.add(1, 0, 0);
    world.set_block_state(
        &support,
        Block::STONE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    test.set_block_default(&center, &Block::SHORT_GRASS).await?;
    let banner = create_ominous_banner();
    let context = BlockPlaceContext {
        clicked_pos: pos,
        clicked_face: BlockDirection::Up,
        cursor_pos: Vector3::new(0.5, 0.5, 0.5),
    };
    let placed = placer.server.block_registry.place_block(
        &placer.player,
        &Block::WHITE_BANNER,
        &placer.server,
        &context,
        &banner,
    );
    test.assert_true(
        matches!(placed, Ok(Some(_))) && world.get_block(&pos) == &Block::WHITE_WALL_BANNER,
        "Banner did not attach to the available wall",
    )?;
    world.set_block_state(
        &support,
        Block::AIR.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    test.assert_true(
        world.get_block_state(&pos).is_air(),
        "Unsupported wall banner remained",
    )?;
    test.assert_true(
        world
            .get_nearby_entities(pos.to_centered_f64(), 1.0)
            .values()
            .any(|entity| {
                entity.get_item_entity().is_some_and(|item| {
                    item.get_item_stack()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .are_equal(&banner)
                })
            }),
        "Wall banner lost its ominous components on support removal",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_end_portal_frame_ring(test: GameTestContext) -> GameTestResult<()> {
    use pumpkin_data::block_properties::EndPortalFrameLikeProperties;
    use pumpkin_util::Hand;

    test.set_dimensions(7, 4, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let player = test
        .spawn_simulated_player("Portal", Vector3::new(2.5, 1., 0.5), GameMode::Survival)
        .await?;
    player.set_held_item(Hand::Right, ItemStack::new(2, &Item::ENDER_EYE))?;
    let center = BlockPos::new(3, 1, 3);
    let last = BlockPos::new(2, 1, 1);
    let frame = &Block::END_PORTAL_FRAME;
    for side in BlockDirection::horizontal() {
        let outward = side.to_offset();
        let facing = absolute_facing(&test, center.offset(outward), center)
            .ok_or_else(|| test.fail("missing frame direction"))?;
        for offset in -1..=1 {
            let pos = center
                .offset_dir(outward, 2)
                .offset_dir(side.rotate_clockwise().to_offset(), offset);
            let mut props = EndPortalFrameLikeProperties::default(frame);
            props.facing = facing;
            props.eye = pos != last;
            test.set_block(&pos, props.to_state_id(frame)).await?;
        }
    }
    // An extra corner frame must not make the last frame look like the middle of a side.
    test.set_block_default(&BlockPos::new(1, 1, 1), frame)
        .await?;
    test.set_block_default(&center, &Block::DIRT).await?;
    player.use_block(&test.absolute_pos(&last), Hand::Right)?;
    test.assert_true(
        player.inventory_count(&Item::ENDER_EYE) == 1,
        "expected one eye to be consumed",
    )?;
    for x in -1..=1 {
        for z in -1..=1 {
            test.assert_block_present(&center.add(x, 0, z), &Block::END_PORTAL)
                .await?;
        }
    }
    test.assert_item_entity_present("minecraft:dirt", &center, 2.)
        .await?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_skull_placement_and_power(test: GameTestContext) -> GameTestResult<()> {
    use crate::entity::EntityBase;
    use pumpkin_data::block_properties::{
        SkeletonSkullLikeProperties, SkeletonWallSkullLikeProperties,
    };
    use pumpkin_world::world::BlockFlags;

    test.set_dimensions(7, 4, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let placer = Placer::spawn(&test).await?;
    let world = server_world(&test)?;
    let center = BlockPos::new(3, 1, 3);
    let pos = test.absolute_pos(&center);
    let player = placer.player.get_entity();
    for rotation in 0..16 {
        player.set_rotation(f32::from(rotation) * 22.5, 0.0);
        placer.place(&test, &Block::DRAGON_HEAD, center.down(), Face::Up, 1.0)?;
        let state = world.get_block_state_id(&pos);
        test.assert_true(
            state.to_block() == &Block::DRAGON_HEAD
                && SkeletonSkullLikeProperties::from_state_id(state).rotation == rotation,
            format!("Wrong dragon head rotation at segment {rotation}"),
        )?;
        test.set_block_default(&center, &Block::AIR).await?;
    }

    // Looking south and down, a later horizontal support still beats the floor.
    player.set_rotation(0.0, 25.0);
    let support = pos.add(1, 0, 0);
    world.set_block_state(
        &support,
        Block::REDSTONE_BLOCK.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    test.set_block_default(&center, &Block::SHORT_GRASS).await?;
    placer.place(&test, &Block::PIGLIN_HEAD, center, Face::Up, 0.5)?;
    let state = world.get_block_state_id(&pos);
    test.assert_true(
        state.to_block() == &Block::PIGLIN_WALL_HEAD
            && SkeletonWallSkullLikeProperties::from_state_id(state).facing
                == HorizontalFacing::West
            && SkeletonWallSkullLikeProperties::from_state_id(state).powered,
        "Piglin head did not attach to the powered support",
    )?;
    world.set_block_state(
        &support,
        Block::AIR.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let state = world.get_block_state_id(&pos);
    test.assert_true(
        state.to_block() == &Block::PIGLIN_WALL_HEAD
            && !SkeletonWallSkullLikeProperties::from_state_id(state).powered,
        "Wall head must survive support removal and lose power",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_chiseled_bookshelf_contents(test: GameTestContext) -> GameTestResult<()> {
    use pumpkin_data::{
        block_properties::ChiseledBookshelfLikeProperties, data_component_impl::ContainerImpl,
    };
    use pumpkin_util::Hand;

    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let player = Placer::spawn(&test).await?.simulated;
    let shelf = BlockPos::new(2, 1, 2);
    let pos = test.absolute_pos(&shelf);
    let mut stack = ItemStack::new(1, &Item::CHISELED_BOOKSHELF);
    stack.set_data_component(ContainerImpl {
        items: vec![(0, ItemStack::new(1, &Item::BOOK))],
    });
    player.set_held_item(Hand::Right, stack)?;
    player.use_block(&pos, Hand::Right)?;
    test.assert_container_contains_count(&shelf, "minecraft:book", 1)
        .await?;
    test.assert_block_state(&shelf, Block::CHISELED_BOOKSHELF.default_state.id)
        .await?;

    // The first interaction also reveals the book placed via the container component.
    player.set_held_item(Hand::Right, ItemStack::new(1, &Item::ENCHANTED_BOOK))?;
    player.use_block(&pos, Hand::Right)?;
    let state = ChiseledBookshelfLikeProperties::from_state_id(test.block_state_id(&shelf).await);
    test.assert_true(
        state.slot_0_occupied && state.slot_4_occupied,
        "Expected both books to be visible",
    )?;
    player.use_block(&pos, Hand::Right)?;
    test.assert_true(
        player.inventory_count(&Item::ENCHANTED_BOOK) == 2,
        "Expected the creative player to keep and retrieve the book",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_decorated_pot_contents(test: GameTestContext) -> GameTestResult<()> {
    use pumpkin_data::data_component_impl::ContainerImpl;
    use pumpkin_util::Hand;

    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let placer = Placer::spawn(&test).await?;
    let player = &placer.simulated;
    let pot = BlockPos::new(2, 1, 2);
    let pos = test.absolute_pos(&pot);
    let mut stack = ItemStack::new(1, &Item::DECORATED_POT);
    // copyOne reads slot zero even if a later slot contains an item.
    stack.set_data_component(ContainerImpl {
        items: vec![(1, ItemStack::new(1, &Item::DIAMOND))],
    });
    player.set_held_item(Hand::Right, stack)?;
    player.use_block(&pos, Hand::Right)?;
    test.assert_container_empty(&pot).await?;

    player.set_held_item(Hand::Right, ItemStack::new(2, &Item::EMERALD))?;
    player.use_block(&pos, Hand::Right)?;
    test.assert_true(
        player.held_item(Hand::Right).item_count == 2,
        "Creative insertion consumed an item",
    )?;
    player.set_gamemode(GameMode::Survival)?;
    player.use_block(&pos, Hand::Right)?;
    test.assert_true(
        player.held_item(Hand::Right).item_count == 1,
        "Survival insertion must consume one item",
    )?;
    player.set_held_item(Hand::Right, ItemStack::new(1, &Item::DIAMOND))?;
    player.use_block(&pos, Hand::Right)?;
    test.assert_container_contains_count(&pot, "minecraft:emerald", 2)
        .await?;
    test.assert_true(
        player.held_item(Hand::Right).item_count == 1,
        "Rejected item was consumed",
    )?;

    let world = server_world(&test)?;
    let mut pick = ItemStack::new(1, &Item::IRON_PICKAXE);
    player.set_held_item(Hand::Right, pick.clone())?;
    test.assert_true(placer.player.break_block(&world, &pos), "Pot mining failed")?;
    test.assert_item_entity_count("minecraft:brick", &pot, 1.0, 4)
        .await?;
    test.assert_item_entity_count("minecraft:emerald", &pot, 1.0, 2)
        .await?;
    test.assert_item_entity_count("minecraft:decorated_pot", &pot, 1.0, 0)
        .await?;

    pick.add_enchantment(&pumpkin_data::Enchantment::SILK_TOUCH, 1);
    for (tool, count) in [(ItemStack::EMPTY.clone(), 1), (pick, 2)] {
        test.set_block_default(&pot, &Block::DECORATED_POT).await?;
        player.set_held_item(Hand::Right, tool)?;
        test.assert_true(placer.player.break_block(&world, &pos), "Pot mining failed")?;
        test.assert_item_entity_count("minecraft:decorated_pot", &pot, 1.0, count)
            .await?;
    }

    let loot_pot = BlockPos::new(3, 1, 2);
    let mut nbt = pumpkin_nbt::NbtCompound::new();
    nbt.put_string("id", "minecraft:decorated_pot".into());
    nbt.put_string("LootTable", "minecraft:pots/trial_chambers/corridor".into());
    nbt.put_int("LootTableSeed", 123);
    test.set_block_with_nbt(&loot_pot, Block::DECORATED_POT.default_state.id, &nbt)
        .await?;
    // The first slot read rolls three emeralds with this seed.
    test.assert_container_contains_count(&loot_pot, "minecraft:emerald", 3)
        .await?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_potent_sulfur(test: GameTestContext) -> GameTestResult<()> {
    use crate::entity::EntityBase;
    use pumpkin_data::block_properties::{PotentSulfurLikeProperties, PotentSulfurState};

    test.set_dimensions(5, 6, 5).await?;
    let pos = BlockPos::new(2, 1, 2);
    test.set_block_default(&pos.down(), &Block::LAVA).await?;
    test.set_block_default(&pos.up(), &Block::WATER).await?;
    test.set_block_default(&pos, &Block::POTENT_SULFUR).await?;
    // A horizontal shape update must correct a stale state, including its ticker.
    test.set_block_default(&BlockPos::new(1, 1, 2), &Block::STONE)
        .await?;
    test.assert_block_state(
        &pos,
        PotentSulfurLikeProperties {
            potent_sulfur_state: PotentSulfurState::Continuous,
        }
        .to_state_id(&Block::POTENT_SULFUR),
    )
    .await?;

    let world = server_world(&test)?;
    let sulfur = world
        .get_block_entity(&test.absolute_pos(&pos))
        .ok_or_else(|| test.fail("Missing potent sulfur"))?;
    let placer = Placer::spawn(&test).await?;
    placer
        .simulated
        .teleport_to(test.absolute_pos(&pos.up()).to_centered_f64())?;
    let entity = placer.player.get_entity();
    test.set_block_default(&pos.up_height(2), &Block::GLASS_PANE)
        .await?;
    sulfur.tick(&world);
    test.assert_true(
        entity.velocity.load().y == 0.0,
        "Blocked geyser launched the player",
    )?;
    test.set_block_default(&pos.up_height(2), &Block::AIR)
        .await?;
    placer.player.set_flying(true);
    entity.fall_distance.store(5.0);
    sulfur.tick(&world);
    test.assert_true(
        entity.velocity.load().y == 0.0 && entity.fall_distance.load() <= 1.0,
        "Flying must skip the launch but still limit fall distance",
    )?;
    placer.player.set_flying(false);
    sulfur.tick(&world);
    test.assert_true(
        entity.velocity.load().y > 0.0,
        "Open geyser did not launch the player",
    )?;
    test.succeed();
    Ok(())
}
