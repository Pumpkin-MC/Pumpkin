use super::LightEngine;
use crate::ProtoChunk;
use crate::chunk::ChunkData;
use crate::chunk::format::LightContainer;
use crate::chunk_system::Chunk;
use crate::chunk_system::generation_cache::Cache;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::Block;
use pumpkin_data::dimension::Dimension;
use std::sync::Arc;

const SURFACE: i32 = 60;

fn sky_light(chunk: &ChunkData, local_x: usize, y: i32, local_z: usize) -> u8 {
    let relative = (y - chunk.section.min_y) as usize;
    chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .sky_light[relative / 16]
        .get(local_x, relative % 16, local_z)
}

fn block_light(chunk: &ChunkData, local_x: usize, y: i32, local_z: usize) -> u8 {
    let relative = (y - chunk.section.min_y) as usize;
    chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .block_light[relative / 16]
        .get(local_x, relative % 16, local_z)
}

/// A loaded level chunk with solid ground, sized light storage, and whatever `carve`
/// puts into it.
fn level_chunk(
    x: i32,
    z: i32,
    carve: impl Fn(&mut Vec<(usize, i32, usize, pumpkin_data::BlockStateId)>),
) -> Arc<ChunkData> {
    let chunk = ChunkData::empty(x, z);
    let mut updates = Vec::new();
    for local_x in 0..16usize {
        for local_z in 0..16usize {
            for y in chunk.section.min_y..=SURFACE {
                updates.push((local_x, y, local_z, Block::STONE.default_state.id));
            }
        }
    }
    carve(&mut updates);
    chunk.set_blocks_batch(updates);
    *chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = chunk.calculate_heightmap();

    // `ChunkData::empty` starts with zero-length light storage; a loaded chunk has one
    // container per section.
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

fn proto_chunk(x: i32, z: i32) -> ProtoChunk {
    use crate::generation::generator::{GeneratorInit, VanillaGenerator, WorldGenerator};
    use pumpkin_util::world_seed::Seed;

    let world_gen = WorldGenerator::Noise(Arc::new(VanillaGenerator::new(
        Seed(42),
        Dimension::OVERWORLD,
    )));
    ProtoChunk::new(x, z, &world_gen)
}

/// The worldgen pass has to light the already loaded chunks around the proto chunk it
/// is generating, not only the proto chunk itself.
///
/// That level branch is the one that reads blocks through the chunk's section lock and
/// writes light through its light mutex, and it is not reachable from any other test.
#[test]
fn the_worldgen_pass_lights_a_loaded_neighbour_chunk() {
    let mut cache = Cache::new(-1, -1, 3);
    for dx in 0..3 {
        for dz in 0..3 {
            let (x, z) = (-1 + dx, -1 + dz);
            cache.chunks.push(if (x, z) == (0, 0) {
                Chunk::Proto(Box::new(proto_chunk(x, z)))
            } else if (x, z) == (1, 0) {
                // The rim column x=16 sits in this chunk: a light source buried in
                // rock, with one air pocket beside it for the flood to reach.
                Chunk::Level(level_chunk(x, z, |updates| {
                    updates.push((0, 30, 5, Block::GLOWSTONE.default_state.id));
                    updates.push((0, 30, 6, Block::AIR.default_state.id));
                }))
            } else {
                Chunk::Level(level_chunk(x, z, |_| {}))
            });
        }
    }

    LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

    let Chunk::Level(lit) = &cache.chunks[(2 * 3 + 1) as usize] else {
        panic!("the neighbour at (1, 0) is not a level chunk");
    };

    assert_eq!(
        sky_light(lit, 0, SURFACE + 5, 5),
        15,
        "the open sky above the neighbour's surface stayed dark"
    );
    assert_eq!(
        sky_light(lit, 0, SURFACE, 5),
        0,
        "sky light reached into solid stone"
    );
    assert_eq!(
        block_light(lit, 0, 30, 5),
        Block::GLOWSTONE.default_state.luminance,
        "the buried light source in the neighbour was never seeded"
    );
    assert_eq!(
        block_light(lit, 0, 30, 6),
        Block::GLOWSTONE.default_state.luminance - 1,
        "the light source did not propagate into the pocket beside it"
    );
}

/// A lit neighbour's sky light already accounts for what reached it horizontally, which a
/// descent down one column cannot see. Re-descending it overwrites that with a darker
/// value, and the centre's edge then receives light from the darkened cell.
#[test]
fn a_lit_neighbour_keeps_the_light_the_descent_cannot_reproduce() {
    // Leaves let the descent through while dimming it, so it reaches the cell and lands
    // below the stored value. Under solid stone it would stop and overwrite nothing.
    const DEPTH: i32 = 4;
    const BURIED: i32 = SURFACE - DEPTH;
    const DESCENT_REACHES: u8 = 15 - (DEPTH as u8 + 1);
    const STORED: u8 = DESCENT_REACHES + 2;

    let mut cache = Cache::new(-1, -1, 3);
    for dx in 0..3 {
        for dz in 0..3 {
            let (x, z) = (-1 + dx, -1 + dz);
            cache.chunks.push(if (x, z) == (0, 0) {
                let mut proto = proto_chunk(x, z);
                // Seal the face the shaft shares with the centre, so only the descent
                // can reach the buried cell.
                for y in BURIED..=SURFACE {
                    proto.set_block_state(15, y, 5, Block::STONE.default_state);
                }
                Chunk::Proto(Box::new(proto))
            } else if (x, z) == (1, 0) {
                let chunk = level_chunk(x, z, |updates| {
                    for y in BURIED..=SURFACE {
                        updates.push((0, y, 5, Block::OAK_LEAVES.default_state.id));
                    }
                });
                chunk
                    .light_populated
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                let mut light = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let relative = (BURIED - chunk.section.min_y) as usize;
                light.sky_light[relative / 16].set(0, relative % 16, 5, STORED);
                drop(light);
                Chunk::Level(chunk)
            } else {
                Chunk::Level(level_chunk(x, z, |_| {}))
            });
        }
    }

    LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

    let Chunk::Level(neighbour) = &cache.chunks[(2 * 3 + 1) as usize] else {
        panic!("the neighbour at (1, 0) is not a level chunk");
    };
    assert_eq!(
        sky_light(neighbour, 0, BURIED, 5),
        STORED,
        "the pass re-descended a lit neighbour and overwrote its stored light"
    );
}

/// A roof at the build limit makes every column's exclusive top the ceiling itself. The
/// shaft under a leaves block in that roof still has to spread sideways into the dark.
#[test]
fn a_shaft_through_a_roof_at_the_ceiling_lights_the_air_beside_it() {
    let mut cache = Cache::new(-1, -1, 3);
    for dx in 0..3 {
        for dz in 0..3 {
            let (x, z) = (-1 + dx, -1 + dz);
            let mut proto = proto_chunk(x, z);
            let ceiling = proto.bottom_y() as i32 + proto.height() as i32 - 1;
            for local_x in 0..16 {
                for local_z in 0..16 {
                    proto.set_block_state(local_x, ceiling, local_z, Block::STONE.default_state);
                }
            }
            if (x, z) == (0, 0) {
                proto.set_block_state(8, ceiling, 8, Block::OAK_LEAVES.default_state);
            }
            cache.chunks.push(Chunk::Proto(Box::new(proto)));
        }
    }

    LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

    let Chunk::Proto(center) = &cache.chunks[(3 * 3) / 2] else {
        panic!("the centre is not a proto chunk");
    };
    let sky = |local_x: usize, y: i32, local_z: usize| {
        let relative = (y - center.bottom_y() as i32) as usize;
        center.light.sky_light[relative / 16].get(local_x, relative % 16, local_z)
    };
    let below_roof = center.bottom_y() as i32 + center.height() as i32 - 3;
    let shaft = sky(8, below_roof, 8);
    assert!(shaft > 1, "the descent did not pass the leaves");
    assert_eq!(
        sky(9, below_roof, 8),
        shaft - 1,
        "the shaft under the roof was never seeded"
    );
}

/// The emitter mask replaces a sweep over the block map, so it may name a section that no
/// longer emits, but never miss one that does -> a missed section is light that never
/// gets seeded.
#[test]
fn the_emitter_mask_names_every_section_that_emits() {
    let mut proto = proto_chunk(0, 0);
    let bottom_y = proto.bottom_y() as i32;

    for (index, y) in [bottom_y + 5, bottom_y + 100, bottom_y + 200]
        .into_iter()
        .enumerate()
    {
        proto.set_block_state(index as i32, y, 0, Block::GLOWSTONE.default_state);
    }

    for local_y in 0..proto.height() as i32 {
        for local_x in 0..16 {
            for local_z in 0..16 {
                let state = proto.get_block_state_raw(local_x, local_y, local_z);
                assert!(
                    crate::lighting::luminance_of(state) == 0
                        || proto.emitter_sections.contains((local_y >> 4) as usize),
                    "section {} emits but is not in the mask",
                    local_y >> 4
                );
            }
        }
    }
}

/// Replacing the only emitter leaves the bit set; the pass then scans a section that turns
/// out to be dark, which costs a scan and never light.
#[test]
fn the_emitter_mask_is_allowed_to_go_stale_upwards() {
    let mut proto = proto_chunk(0, 0);
    let y = proto.bottom_y() as i32 + 5;
    let section = ((y - proto.bottom_y() as i32) >> 4) as usize;

    proto.set_block_state(0, y, 0, Block::GLOWSTONE.default_state);
    assert!(proto.emitter_sections.contains(section));

    proto.set_block_state(0, y, 0, Block::AIR.default_state);
    assert!(
        proto.emitter_sections.contains(section),
        "clearing the bit would need a count, and over-reporting is the safe direction"
    );
}

/// A lit proto rim chunk can hold block light in a section with no emitter. That stored
/// light has to be seeded, or it never reaches the centre's border.
#[test]
fn a_proto_rim_chunk_seeds_its_stored_block_light() {
    const SECTION: usize = 3;

    let mut proto = proto_chunk(1, 0);
    assert!(!proto.emitter_sections.contains(SECTION));
    proto.light.block_light[SECTION].set(0, 8, 5, 14);
    let chunk = Chunk::Proto(Box::new(proto));

    assert!(
        crate::lighting::section_flags::block_light_seeds(&chunk, true).contains(SECTION),
        "stored light in a rim proto chunk was not seeded"
    );
    assert!(
        !crate::lighting::section_flags::block_light_seeds(&chunk, false).contains(SECTION),
        "the centre chunk should seed from emitters only"
    );
}

/// Vanilla `getLightDampeningInto`, as `canBeGrass` and `canBeNylium` read it: a covering
/// bottom face above shuts the block below off, whatever its opacity.
#[test]
fn a_covering_bottom_face_shuts_the_top_face_below() {
    use pumpkin_data::block_properties::SlabType;
    use pumpkin_data::{BlockDirection, BlockState, Property};

    let grass = Block::GRASS_BLOCK.default_state;
    let into = |above: &BlockState| {
        LightEngine::get_light_dampening_into(grass, above, BlockDirection::Up, above.opacity)
    };
    let slab = |half| {
        Block::OAK_SLAB
            .from_properties(&[Property::SlabType(half), Property::Waterlogged(false)])
            .to_state_id(&Block::OAK_SLAB)
            .to_state()
    };

    assert_eq!(
        into(slab(SlabType::Bottom)),
        16,
        "a bottom slab covers the face"
    );
    assert_eq!(
        into(slab(SlabType::Top)),
        0,
        "a top slab leaves the face open"
    );
    assert_eq!(
        into(Block::STONE.default_state),
        15,
        "a cube is only its opacity"
    );
    assert_eq!(into(Block::AIR.default_state), 0);
}

/// `GenerationCache::get_*_light_level` reads what vanilla `WorldGenRegion` gets from the
/// level's light engine: sky 15 above the world (`SkyLightSectionStorage.getLightValue`),
/// block 0 without data (`BlockLightSectionStorage.getLightValue`), and the stored value
/// in both proto and level chunks.
#[test]
fn the_cache_light_lookup_matches_vanilla_light_storage() {
    use super::{cache_block_light, cache_sky_light};
    use crate::generation::height_limit::HeightLimitView;
    use pumpkin_util::math::position::BlockPos;

    let mut cache = Cache::new(-1, -1, 3);
    for dx in 0..3 {
        for dz in 0..3 {
            let (x, z) = (-1 + dx, -1 + dz);
            cache.chunks.push(if (x, z) == (0, 0) {
                Chunk::Proto(Box::new(proto_chunk(x, z)))
            } else if (x, z) == (1, 0) {
                Chunk::Level(level_chunk(x, z, |updates| {
                    updates.push((0, 30, 5, Block::GLOWSTONE.default_state.id));
                    updates.push((0, 30, 6, Block::AIR.default_state.id));
                }))
            } else {
                Chunk::Level(level_chunk(x, z, |_| {}))
            });
        }
    }
    LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

    let bottom = i32::from(cache.bottom_y());
    let top = bottom + cache.height() as i32;

    // Proto centre: stored values, open sky above the world, dark below it.
    let Chunk::Proto(centre) = &cache.chunks[4] else {
        panic!("the centre is not a proto chunk");
    };
    let surface = centre.top_block_height_exclusive(8, 8);
    let stored_sky = centre.light.sky_light[((surface - bottom) / 16) as usize].get(
        8,
        ((surface - bottom) % 16) as usize,
        8,
    );
    assert_eq!(
        cache_sky_light(&cache, &BlockPos::new(8, surface, 8)),
        stored_sky
    );
    assert_eq!(cache_sky_light(&cache, &BlockPos::new(8, top, 8)), 15);
    assert_eq!(cache_block_light(&cache, &BlockPos::new(8, top, 8)), 0);
    assert_eq!(cache_sky_light(&cache, &BlockPos::new(8, bottom - 1, 8)), 0);

    // Level neighbour: the runtime cursor's values.
    let Chunk::Level(lit) = &cache.chunks[7] else {
        panic!("the neighbour at (1, 0) is not a level chunk");
    };
    assert_eq!(
        cache_sky_light(&cache, &BlockPos::new(16, SURFACE + 5, 5)),
        sky_light(lit, 0, SURFACE + 5, 5)
    );
    assert_eq!(
        cache_block_light(&cache, &BlockPos::new(16, 30, 6)),
        block_light(lit, 0, 30, 6)
    );
    assert_eq!(cache_sky_light(&cache, &BlockPos::new(16, top, 5)), 15);

    // Outside the cache nothing is loaded.
    assert_eq!(
        cache_sky_light(&cache, &BlockPos::new(48, SURFACE + 5, 8)),
        0
    );
}

/// A dimension without sky light stores 0 in every proto section. Vanilla has no sky
/// engine there, and every sky read is 0.
#[test]
fn the_cache_light_lookup_reads_no_sky_without_skylight() {
    use super::cache_sky_light;
    use pumpkin_util::math::position::BlockPos;

    let mut cache = Cache::new(-1, -1, 3);
    for dx in 0..3 {
        for dz in 0..3 {
            let (x, z) = (-1 + dx, -1 + dz);
            cache.chunks.push(if (x, z) == (0, 0) {
                Chunk::Proto(Box::new(proto_chunk(x, z)))
            } else {
                Chunk::Level(level_chunk(x, z, |_| {}))
            });
        }
    }
    LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, false);

    assert_eq!(
        cache_sky_light(&cache, &BlockPos::new(8, SURFACE + 100, 8)),
        0
    );
}

/// Loaded `Chunk::Level` chunks with `light_populated == false` (preserved by
/// `needs_relighting`) will not run another worldgen lighting pass, so horizontal
/// skylight from a newly lit proto neighbour must still propagate under their roofs.
#[test]
fn horizontal_skylight_reaches_unlit_level_neighbour_under_roof() {
    const ROOF_Y: i32 = SURFACE + 4;
    const CAVITY_Y: i32 = SURFACE + 2;

    let mut cache = Cache::new(-1, -1, 3);
    for dx in 0..3 {
        for dz in 0..3 {
            let (x, z) = (-1 + dx, -1 + dz);
            cache.chunks.push(if (x, z) == (0, 0) {
                let mut proto = proto_chunk(x, z);
                for lx in 0..16 {
                    for lz in 0..16 {
                        for y in i32::from(proto.bottom_y())..=SURFACE {
                            proto.set_block_state(lx, y, lz, Block::STONE.default_state);
                        }
                    }
                }
                Chunk::Proto(Box::new(proto))
            } else if (x, z) == (1, 0) {
                // Roof blocks vertical sky light into `(0, CAVITY_Y, 5)`, leaving only
                // horizontal propagation from the open-sky proto chunk at `(15, CAVITY_Y, 5)`.
                let lvl = level_chunk(x, z, |updates| {
                    for lx in 0..4 {
                        for lz in 3..8 {
                            updates.push((lx, ROOF_Y, lz, Block::STONE.default_state.id));
                        }
                    }
                });
                assert!(
                    !lvl.light_populated
                        .load(std::sync::atomic::Ordering::Relaxed)
                );
                Chunk::Level(lvl)
            } else {
                Chunk::Level(level_chunk(x, z, |_| {}))
            });
        }
    }

    LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

    let Chunk::Level(neighbour) = &cache.chunks[(2 * 3 + 1) as usize] else {
        panic!("the neighbour at (1, 0) is not a level chunk");
    };
    assert_eq!(
        sky_light(neighbour, 0, CAVITY_Y, 5),
        14,
        "horizontal sky light failed to reach under the roof of an unlit loaded neighbour"
    );
}
