use super::*;

use crate::test_support::TestServer;
use pumpkin_data::dimension::Dimension;
use pumpkin_world::chunk::ChunkData;

#[tokio::test]
async fn sign_bucket_pickup_rechecks_support() -> Result<(), Box<dyn std::error::Error>> {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(5, 64, 5);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    for (sign, support) in [
        (&Block::OAK_SIGN, pos.down()),
        (&Block::BIRCH_WALL_SIGN, pos.add(0, 0, 1)),
        (&Block::POPLAR_HANGING_SIGN, pos.up()),
        (&Block::WARPED_WALL_HANGING_SIGN, pos.add(1, 0, 0)),
    ] {
        world.set_block_state(&support, Block::STONE.default_state.id, BlockFlags::empty());
        world.set_block_state(&pos, sign.default_state.id, BlockFlags::empty());
        let fill = || {
            try_place_liquid(
                &world,
                &Item::WATER_BUCKET,
                pos,
                BlockDirection::Up,
                false,
                None,
            )
        };
        assert_eq!(fill(), Some(pos));
        assert!(world.get_block_state_id(&pos).is_waterlogged());
        assert_eq!(try_pickup_fluid_at(&world, pos), Some(&Item::WATER_BUCKET));
        assert_eq!(world.get_block_state_id(&pos), sign.default_state.id);
        assert_eq!(fill(), Some(pos));
        // Suppress shape updates so pickup sees an unsupported sign.
        world.set_block_state(
            &support,
            Block::AIR.default_state.id,
            BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        assert!(world.get_block_state_id(&pos).is_waterlogged());
        assert_eq!(try_pickup_fluid_at(&world, pos), Some(&Item::WATER_BUCKET));
        if sign == &Block::WARPED_WALL_HANGING_SIGN {
            assert_eq!(world.get_block_state_id(&pos), sign.default_state.id);
        } else {
            assert!(world.get_block_state(&pos).is_air(), "{}", sign.name);
        }
    }
    let edge = BlockPos::new(5, 64, 15);
    let wall = &Block::OAK_WALL_SIGN;
    let wet = wall
        .set_waterlogged(wall.default_state.id, true)
        .ok_or("missing waterlogged state")?;
    world.set_block_state(&edge, wet, BlockFlags::UPDATE_KNOWN_SHAPE);
    assert!(!world.is_loaded(&edge.add(0, 0, 1)));
    assert_eq!(try_pickup_fluid_at(&world, edge), Some(&Item::WATER_BUCKET));
    assert_eq!(world.get_block_state_id(&edge), wall.default_state.id);
    Ok(())
}

#[tokio::test]
async fn heavy_core_water_bucket_behaviour() -> Result<(), Box<dyn std::error::Error>> {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let base = BlockPos::new(5, 64, 5);
    world
        .level
        .loaded_chunks
        .insert(base.chunk_position(), ChunkData::empty_sync(0, 0));

    let dry = Block::HEAVY_CORE.default_state.id;
    let wet = Block::HEAVY_CORE
        .set_waterlogged(dry, true)
        .ok_or("missing waterlogged heavy core state")?;

    world.set_block_state(&base, dry, BlockFlags::empty());
    assert_eq!(
        try_place_liquid(
            &world,
            &Item::WATER_BUCKET,
            base,
            BlockDirection::Up,
            false,
            None,
        ),
        Some(base)
    );
    assert_eq!(world.get_block_state_id(&base), wet);
    assert!(world.is_fluid_tick_scheduled(&base, &Fluid::WATER));

    let already_wet = base.add(1, 0, 0);
    world.set_block_state(&already_wet, dry, BlockFlags::empty());
    world.set_block_state(&already_wet, wet, BlockFlags::empty());
    assert_eq!(
        try_place_liquid(
            &world,
            &Item::WATER_BUCKET,
            already_wet,
            BlockDirection::Up,
            false,
            None,
        ),
        Some(already_wet)
    );
    assert_eq!(world.get_block_state_id(&already_wet), wet);
    assert!(!world.is_fluid_tick_scheduled(&already_wet, &Fluid::WATER));

    let pickup_pos = base.add(2, 0, 0);
    world.set_block_state(&pickup_pos, dry, BlockFlags::empty());
    world.set_block_state(&pickup_pos, wet, BlockFlags::empty());
    assert_eq!(
        try_pickup_fluid_at(&world, pickup_pos),
        Some(&Item::WATER_BUCKET)
    );
    assert_eq!(world.get_block_state_id(&pickup_pos), dry);
    assert!(!world.is_fluid_tick_scheduled(&pickup_pos, &Fluid::WATER));
    assert_eq!(try_pickup_fluid_at(&world, pickup_pos), None);

    let dispenser_pos = base.add(0, 0, 2);
    let dispenser_target = dispenser_pos.offset(BlockDirection::East.to_offset());
    world.set_block_state(&dispenser_target, dry, BlockFlags::empty());
    let dispenser_state = world.get_block_state_id(&dispenser_pos);
    assert!(dispense_filled_bucket_at(
        &world,
        dispenser_pos,
        BlockDirection::East,
        &ItemStack::new(1, &Item::WATER_BUCKET),
    ));
    assert_eq!(world.get_block_state_id(&dispenser_target), wet);
    assert_eq!(world.get_block_state_id(&dispenser_pos), dispenser_state);

    let already_wet_dispenser_pos = base.add(0, 0, 4);
    let already_wet_dispenser_target =
        already_wet_dispenser_pos.offset(BlockDirection::East.to_offset());
    world.set_block_state(&already_wet_dispenser_target, wet, BlockFlags::empty());
    assert!(dispense_filled_bucket_at(
        &world,
        already_wet_dispenser_pos,
        BlockDirection::East,
        &ItemStack::new(1, &Item::WATER_BUCKET),
    ));
    assert_eq!(world.get_block_state_id(&already_wet_dispenser_target), wet);
    Ok(())
}

#[tokio::test]
async fn unsupported_waterlogged_lantern_breaks_on_pickup() -> Result<(), Box<dyn std::error::Error>>
{
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = BlockPos::new(5, 64, 5);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    let lantern = &Block::LANTERN;
    let wet = lantern
        .set_waterlogged(lantern.default_state.id, true)
        .ok_or("missing wet lantern")?;
    world.set_block_state(&pos, wet, BlockFlags::UPDATE_KNOWN_SHAPE);
    assert_eq!(try_pickup_fluid_at(&world, pos), Some(&Item::WATER_BUCKET));
    assert!(world.get_block_state(&pos).is_air());
    Ok(())
}
