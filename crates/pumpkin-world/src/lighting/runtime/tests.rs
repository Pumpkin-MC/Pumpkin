use super::{ChunkCursor, ChunkData, DynamicLightEngine, FxHashSet, LIGHT_UPDATES_PER_PASS};
use crate::chunk::format::LightContainer;
use crate::level::Level;
use crate::lighting::sky_light_height::{SkyLightHeightMigration, SkyLightTier};
use pumpkin_config::world::LevelConfig;
use pumpkin_data::block_properties::{Facing, Half, SlabType, StairsShape};
use pumpkin_data::dimension::Dimension;
use pumpkin_data::{Block, BlockStateId, Property};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use std::sync::Arc;
use tempfile::TempDir;

const SURFACE: i32 = 60;

fn flat_chunk(cx: i32, cz: i32) -> Arc<ChunkData> {
    let chunk = ChunkData::empty(cx, cz);
    let mut updates = Vec::new();
    for x in 0..16usize {
        for z in 0..16usize {
            for y in 0..=SURFACE {
                updates.push((x, y, z, Block::STONE.default_state.id));
            }
        }
    }
    chunk.set_blocks_batch(updates);
    *chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = chunk.calculate_heightmap();

    // `ChunkData::empty` starts with zero-length light storage, where every sky read
    // answers 15. A loaded chunk has one container per section.
    let mut light = chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    light.sky_light = (0..chunk.section.count)
        .map(|_| LightContainer::new_empty(0))
        .collect();
    light.block_light = (0..chunk.section.count)
        .map(|_| LightContainer::new_empty(0))
        .collect();
    drop(light);

    Arc::new(chunk)
}

fn level_with(positions: &[(i32, i32)]) -> (Arc<Level>, TempDir) {
    let dir = TempDir::new().expect("temp dir");
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        dir.path().to_path_buf(),
        42,
        Dimension::OVERWORLD,
    )
    .expect("open test level");
    for &(cx, cz) in positions {
        level
            .loaded_chunks
            .insert(Vector2::new(cx, cz), flat_chunk(cx, cz));
    }
    (level, dir)
}

/// At a chunk border the fast tier answer holds only if the neighbour's near-border
/// quadrant carries it too, and a neighbour that is not loaded counts as diverged.
/// checked the wiring around AND: that [`DynamicLightEngine::sky_tier`] consults the
/// neighbour at all, that it picks the right one of the four sides, and that it leaves
/// inland columns alone -> don't pay for a border they are not on.
#[tokio::test]
async fn the_border_gate_downgrades_only_edge_columns() {
    // Deep below the cut, where the chunk-local answer is a fast one.
    let border = BlockPos::new(15, 20, 2);
    let inland = BlockPos::new(8, 20, 2);

    let (level, _dir) = level_with(&[(0, 0), (1, 0)]);
    let mut cursor = ChunkCursor::new(&level);
    assert_eq!(
        DynamicLightEngine::sky_tier(&mut cursor, &border),
        SkyLightTier::NoOpenSky,
        "two untouched chunks: the border column keeps the fast path"
    );

    let neighbour = level
        .loaded_chunks
        .get(&Vector2::new(1, 0))
        .expect("the neighbour was loaded")
        .value()
        .clone();
    SkyLightHeightMigration::get(&neighbour);
    SkyLightHeightMigration::mark_quadrant_diverged(&neighbour, 0, 2);

    assert_eq!(
        DynamicLightEngine::sky_tier(&mut cursor, &border),
        SkyLightTier::Unknown,
        "the adjoining quadrant across the border diverged, so the fast answer no \
         longer holds for this column"
    );
    assert_eq!(
        DynamicLightEngine::sky_tier(&mut cursor, &inland),
        SkyLightTier::NoOpenSky,
        "a column that is not on the border must not pay for the neighbour"
    );

    // The same column again, with nothing at all on the other side.
    let (lonely, _lonely_dir) = level_with(&[(0, 0)]);
    let mut cursor = ChunkCursor::new(&lonely);
    assert_eq!(
        DynamicLightEngine::sky_tier(&mut cursor, &border),
        SkyLightTier::Unknown,
        "an unloaded neighbour has to count as diverged"
    );
    assert_eq!(
        DynamicLightEngine::sky_tier(&mut cursor, &inland),
        SkyLightTier::NoOpenSky
    );
}

/// Only a real light property may decide whether the engine runs. The premises are
/// asserted, so the test fails loudly if the block data stops backing them.
#[test]
fn a_change_is_light_neutral_exactly_when_both_properties_match() {
    let stone = Block::STONE.default_state;
    let dirt = Block::DIRT.default_state;
    let air = Block::AIR.default_state;
    let glowstone = Block::GLOWSTONE.default_state;

    assert_eq!(stone.opacity, dirt.opacity, "premise: both fully opaque");
    assert_eq!(stone.luminance, dirt.luminance, "premise: neither glows");
    assert!(
        !crate::lighting::LightEngine::has_different_light_properties(stone, dirt),
        "swapping one opaque block for another cannot move any light"
    );

    assert_ne!(stone.opacity, air.opacity, "premise: opacity differs");
    assert!(
        crate::lighting::LightEngine::has_different_light_properties(stone, air),
        "opening a solid block up has to reach the engine"
    );

    assert_ne!(stone.luminance, glowstone.luminance, "premise: one glows");
    assert!(
        crate::lighting::LightEngine::has_different_light_properties(stone, glowstone),
        "a block that starts glowing has to reach the engine"
    );

    let stair_a = Block::OAK_STAIRS.default_state;
    let stair_b = Block::OAK_STAIRS
        .states
        .iter()
        .find(|s| s.id != stair_a.id)
        .expect("stairs have more than one state");
    assert!(
        crate::lighting::LightEngine::has_different_light_properties(stair_a, stair_b),
        "rotating a stair must reach the engine"
    );
}

/// Vanilla `blockNodesToCheck` collapses repeats.
/// drain is checked once, against the state it ended on. Only the end state can be
/// observed, because nothing drained in between.
#[tokio::test]
async fn repeated_touches_settle_on_the_state_the_position_ended_on() {
    let pos = BlockPos::new(8, SURFACE + 3, 8);
    let beside = BlockPos::new(9, SURFACE + 3, 8);
    // Each engine gets its own chunk, so neither run starts from light the other left.
    let fresh = || {
        let (level, dir) = level_with(&[(0, 0)]);
        let chunk = level
            .loaded_chunks
            .get(&Vector2::new(0, 0))
            .expect("loaded")
            .clone();
        (level, chunk, dir)
    };
    let set = |chunk: &ChunkData, id| {
        chunk.set_block_absolute_y(8, pos.0.y, 8, id);
    };
    let observe = |engine: &DynamicLightEngine, level: &Arc<Level>| {
        (
            engine.get_block_light_level(level, &pos),
            engine.get_block_light_level(level, &beside),
        )
    };

    // Toggled several times, ending lit.
    let (many_level, many_chunk, _many_dir) = fresh();
    let many = DynamicLightEngine::new();
    for i in 0..8 {
        set(
            &many_chunk,
            if i % 2 == 0 {
                Block::GLOWSTONE.default_state.id
            } else {
                Block::AIR.default_state.id
            },
        );
        many.update_lighting_at(pos);
    }
    set(&many_chunk, Block::GLOWSTONE.default_state.id);
    many.update_lighting_at(pos);
    settle(&many, &many_level);
    let after_many = observe(&many, &many_level);

    let luminance = Block::GLOWSTONE.default_state.luminance;
    assert_eq!(
        after_many,
        (Some(luminance), Some(luminance - 1)),
        "the surviving glowstone must light its own cell and spread from it"
    );

    // The same end state reached in one touch has to agree.
    let (once_level, once_chunk, _once_dir) = fresh();
    let once = DynamicLightEngine::new();
    set(&once_chunk, Block::GLOWSTONE.default_state.id);
    once.update_lighting_at(pos);
    settle(&once, &once_level);

    assert_eq!(
        observe(&once, &once_level),
        after_many,
        "collapsing the repeats changed the result"
    );
}

/// Sky light 15 above the flat surface, dark below, as the initial pass leaves it.
fn open_sky(chunk: &ChunkData) {
    let min_y = chunk.section.min_y;
    let mut light = chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (index, section) in light.sky_light.iter_mut().enumerate() {
        for y in 0..16 {
            if min_y + (index * 16 + y) as i32 <= SURFACE {
                continue;
            }
            for x in 0..16 {
                for z in 0..16 {
                    section.set(x, y, z, 15);
                }
            }
        }
    }
}

fn settle(engine: &DynamicLightEngine, level: &Arc<Level>) {
    assert!(
        (0..64).any(|_| {
            engine.drain_queued(level);
            engine.queues_empty()
        }),
        "light updates did not converge"
    );
}

/// Places `state` at `pos` in a sunlit flat world and returns the settled level.
fn place_in_open_sky(
    pos: BlockPos,
    state: BlockStateId,
    extra: &[(BlockPos, BlockStateId)],
) -> (DynamicLightEngine, Arc<Level>, TempDir) {
    let (level, dir) = level_with(&[(0, 0)]);
    let chunk = level
        .loaded_chunks
        .get(&Vector2::new(0, 0))
        .expect("loaded")
        .clone();
    open_sky(&chunk);
    let engine = DynamicLightEngine::new();
    for &(at, id) in extra {
        chunk.set_block_absolute_y(at.0.x as usize, at.0.y, at.0.z as usize, id);
        engine.update_lighting_at(at);
    }
    settle(&engine, &level);

    chunk.set_block_absolute_y(pos.0.x as usize, pos.0.y, pos.0.z as usize, state);
    *chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = chunk.calculate_heightmap();
    engine.update_lighting_at(pos);
    settle(&engine, &level);
    (engine, level, dir)
}

/// A bottom slab keeps its own sky but cuts the column below, which refills from the
/// side at one less.
#[tokio::test]
async fn a_bottom_slab_darkens_the_column_below_it() {
    let slab = Block::OAK_SLAB.default_state;
    assert_eq!(slab.opacity, 0, "premise: a bottom slab is not opaque");

    let pos = BlockPos::new(8, SURFACE + 3, 8);
    let (engine, level, _dir) = place_in_open_sky(pos, slab.id, &[]);

    assert_eq!(engine.get_sky_light_level(&level, &pos), 15);
    for y in [SURFACE + 2, SURFACE + 1] {
        assert_eq!(
            engine.get_sky_light_level(&level, &BlockPos::new(8, y, 8)),
            14,
            "the cell at y={y} under the slab kept direct sky"
        );
    }
}

/// A top slab covers its own top face, so not even its own cell sees the sky.
#[tokio::test]
async fn a_top_slab_has_no_direct_sky() {
    let slab = Block::OAK_SLAB
        .from_properties(&[
            Property::SlabType(SlabType::Top),
            Property::Waterlogged(false),
        ])
        .to_state_id(&Block::OAK_SLAB);
    assert_eq!(
        BlockStateId::to_state(slab).opacity,
        0,
        "premise: not opaque"
    );

    let pos = BlockPos::new(8, SURFACE + 3, 8);
    let (engine, level, _dir) = place_in_open_sky(pos, slab, &[]);

    assert_eq!(engine.get_sky_light_level(&level, &pos), 14);
    assert_eq!(
        engine.get_sky_light_level(&level, &BlockPos::new(8, SURFACE + 2, 8)),
        14
    );
}

/// A stair's side face cuts a cell that was lit only through the stair's position.
#[tokio::test]
async fn a_stair_side_face_darkens_a_cell_lit_only_through_it() {
    let stair = Block::OAK_STAIRS
        .from_properties(&[
            Property::Facing(Facing::East),
            Property::Half(Half::Bottom),
            Property::StairsShape(StairsShape::Straight),
            Property::Waterlogged(false),
        ])
        .to_state_id(&Block::OAK_STAIRS);
    assert!(
        crate::lighting::occlusion::face_occludes(stair, pumpkin_data::BlockDirection::East),
        "premise: an east-facing stair covers its east face"
    );

    // Pocket east of the stair, closed everywhere else
    let y = SURFACE + 1;
    let pocket = BlockPos::new(9, y, 8);
    let stone = Block::STONE.default_state.id;
    let walls = [
        BlockPos::new(9, y + 1, 8),
        BlockPos::new(10, y, 8),
        BlockPos::new(9, y, 7),
        BlockPos::new(9, y, 9),
    ]
    .map(|at| (at, stone));

    let pos = BlockPos::new(8, y, 8);
    let (engine, level, _dir) = place_in_open_sky(pos, stair, &walls);

    assert_eq!(engine.get_sky_light_level(&level, &pos), 15);
    assert_eq!(
        engine.get_sky_light_level(&level, &pocket),
        0,
        "light still leaks through the stair's covered face"
    );
}

/// Block light along x at `y`, for a row starting at `from_x`.
fn block_light_row(
    engine: &DynamicLightEngine,
    level: &Arc<Level>,
    from_x: i32,
    y: i32,
    len: i32,
) -> Vec<Option<u8>> {
    (from_x..from_x + len)
        .map(|x| engine.get_block_light_level(level, &BlockPos::new(x, y, 8)))
        .collect()
}

fn place(engine: &DynamicLightEngine, level: &Arc<Level>, pos: BlockPos, id: BlockStateId) {
    let chunk = level
        .loaded_chunks
        .get(&Vector2::new(0, 0))
        .expect("loaded")
        .clone();
    chunk.set_block_absolute_y(pos.0.x as usize, pos.0.y, pos.0.z as usize, id);
    engine.update_lighting_at(pos);
    settle(engine, level);
}

/// An emission increase left over by the budget must not light a cell whose emitter was
/// removed before the increase ran.
#[tokio::test]
async fn a_leftover_emission_does_not_outlive_its_emitter() {
    let (level, _dir) = level_with(&[(0, 0)]);
    let chunk = level
        .loaded_chunks
        .get(&Vector2::new(0, 0))
        .expect("loaded")
        .clone();
    let engine = DynamicLightEngine::new();
    let pos = BlockPos::new(8, SURFACE + 2, 8);

    chunk.set_block_absolute_y(8, pos.0.y, 8, Block::GLOWSTONE.default_state.id);
    engine.update_lighting_at(pos);
    // Only the node checks, as when the budget runs out before the increases.
    let mut cursor = ChunkCursor::new(&level);
    let mut budget = LIGHT_UPDATES_PER_PASS;
    engine.check_pending_nodes(&mut cursor, &mut budget, &mut FxHashSet::default());

    chunk.set_block_absolute_y(8, pos.0.y, 8, Block::AIR.default_state.id);
    engine.update_lighting_at(pos);
    settle(&engine, &level);

    assert_eq!(engine.get_block_light_level(&level, &pos), Some(0));
}

/// Vanilla `BlockLightEngine.propagateDecrease`: a lit emitter the decrease reaches is
/// zeroed and decreased too, so the removed light it passed on goes with it.
#[tokio::test]
async fn removing_a_source_takes_its_light_through_a_weaker_emitter() {
    let (level, _dir) = level_with(&[(0, 0)]);
    let engine = DynamicLightEngine::new();
    let y = SURFACE + 2;
    let torch = BlockPos::new(4, y, 8);
    place(&engine, &level, torch, Block::TORCH.default_state.id);
    place(
        &engine,
        &level,
        BlockPos::new(5, y, 8),
        Block::REDSTONE_TORCH.default_state.id,
    );
    place(&engine, &level, torch, Block::AIR.default_state.id);

    let redstone = Block::REDSTONE_TORCH.default_state.luminance;
    let expected = [
        redstone - 1,
        redstone,
        redstone - 1,
        redstone - 2,
        redstone - 3,
    ]
    .map(Some)
    .to_vec();
    assert_eq!(block_light_row(&engine, &level, 4, y, 5), expected);
}

/// Vanilla `BlockLightEngine.checkNode`: a new emitter dimmer than the light already in
/// its cell keeps the brighter light that still reaches it.
#[tokio::test]
async fn a_dim_emitter_keeps_the_brighter_light_reaching_its_cell() {
    let (level, _dir) = level_with(&[(0, 0)]);
    let engine = DynamicLightEngine::new();
    let y = SURFACE + 2;
    place(
        &engine,
        &level,
        BlockPos::new(4, y, 8),
        Block::TORCH.default_state.id,
    );
    let before = block_light_row(&engine, &level, 4, y, 5);
    place(
        &engine,
        &level,
        BlockPos::new(5, y, 8),
        Block::REDSTONE_TORCH.default_state.id,
    );

    assert_eq!(block_light_row(&engine, &level, 4, y, 5), before);
}

/// Upstream #3279: sky decrease read 15 below `min_y` and queued downward forever.
/// The chunk's own section range bounds the flood, at both ends and one past them.
#[tokio::test]
async fn propagation_stops_at_the_world_edges() {
    let (level, _dir) = level_with(&[(0, 0)]);
    let chunk = level
        .loaded_chunks
        .get(&Vector2::new(0, 0))
        .expect("loaded")
        .clone();
    let bottom = chunk.section.min_y;
    let top = bottom + (chunk.section.count * 16) as i32 - 1;
    let engine = DynamicLightEngine::new();

    for y in [bottom - 1, bottom, top, top + 1] {
        let pos = BlockPos::new(8, y, 8);
        chunk.set_block_absolute_y(8, y, 8, Block::GLOWSTONE.default_state.id);
        engine.update_lighting_at(pos);
        engine.queue_sky_light_decrease(pos, 15);
        engine.queue_sky_light_increase(pos, 15);
    }

    assert!(
        (0..64).any(|_| {
            engine.drain_queued(&level);
            engine.queues_empty()
        }),
        "light updates at the world edges did not converge"
    );
    for y in [bottom, top] {
        assert_eq!(
            engine.get_block_light_level(&level, &BlockPos::new(8, y, 8)),
            Some(Block::GLOWSTONE.default_state.luminance),
            "the glowstone at y={y} must light its own cell"
        );
    }
    assert_eq!(
        engine.get_block_light_level(&level, &BlockPos::new(8, bottom - 1, 8)),
        None,
        "below the world there is nothing to light"
    );
}

#[tokio::test]
async fn broken_emitter_does_not_restore_phantom_light_from_queued_emission() {
    let (level, _dir) = level_with(&[(0, 0)]);
    let chunk = level
        .loaded_chunks
        .get(&Vector2::new(0, 0))
        .expect("loaded")
        .clone();
    let engine = DynamicLightEngine::new();
    let pos = BlockPos::new(8, SURFACE + 2, 8);

    engine.queue_block_light_emission(pos, Block::GLOWSTONE.default_state.luminance);
    chunk.set_block_absolute_y(8, pos.0.y, 8, Block::AIR.default_state.id);
    settle(&engine, &level);

    assert_eq!(engine.get_block_light_level(&level, &pos), Some(0));
}
