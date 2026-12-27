//! In a file of its own, as the loaded tags are shared by the whole test process.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use pumpkin_data::{
    dimension::Dimension,
    loaded_tags::{self, ResolvedTag},
    noise_router::BaseNoiseRouters,
    structures::{
        ConcentricRingsStructurePlacement, StructureKeys, StructurePlacementType, StructureSet,
    },
    tag::RegistryKey,
};
use pumpkin_util::{math::position::BlockPos, world_seed::Seed};
use pumpkin_world::generation::{
    GlobalRandomConfig,
    generator::{
        GeneratorInit, VanillaGenerator, WorldGenerator,
        structure_finder::{StructureSearch, find_nearest_structure, find_nearest_structure_start},
    },
    noise::router::proto_noise_router::ProtoNoiseRouters,
    proto_chunk::ProtoChunk,
    structure::placement::GlobalStructureCache,
};

const SEED: i64 = 0;

/// The built-in tags, for one test at a time.
fn built_in_tags() -> MutexGuard<'static, ()> {
    static TAGS: Mutex<()> = Mutex::new(());
    let guard = TAGS.lock().unwrap_or_else(PoisonError::into_inner);
    loaded_tags::load(HashMap::new());
    guard
}

/// Every stronghold, looked up ring by ring as chunk generation does before the search is done.
fn looked_up(
    cache: &GlobalStructureCache,
    rings: &ConcentricRingsStructurePlacement,
) -> Vec<(i32, i32)> {
    let mut chunks = Vec::new();
    cache.collect_strongholds_in_range(SEED, rings, 0, 0, 1 << 20, &mut chunks);
    chunks
}

#[test]
fn a_tag_reload_does_not_move_the_strongholds_of_a_world() -> Result<(), &'static str> {
    let _tags = built_in_tags();
    let StructurePlacementType::ConcentricRings(rings) =
        &StructureSet::STRONGHOLDS.placement.placement_type
    else {
        return Err("strongholds are not placed in rings");
    };
    let router = ProtoNoiseRouters::generate(
        BaseNoiseRouters::from_dimension(&Dimension::OVERWORLD),
        &GlobalRandomConfig::new(SEED as u64, false),
    )
    .multi_noise;
    let new_world = || GlobalStructureCache::with_background_strongholds(SEED, rings, &router);

    let expected = looked_up(&new_world(), rings);
    let half_looked_up = new_world();
    assert_eq!(looked_up(&half_looked_up, rings), expected);
    let untouched = new_world();

    // A data pack takes all biomes out of the tag strongholds move to.
    loaded_tags::load(HashMap::from([(
        RegistryKey::WorldgenBiome,
        BTreeMap::new(),
    )]));

    assert_eq!(half_looked_up.get_stronghold_chunks(), expected);
    assert_eq!(looked_up(&untouched, rings), expected);
    assert_eq!(untouched.get_stronghold_chunks(), expected);
    assert_ne!(new_world().get_stronghold_chunks(), expected);
    Ok(())
}

#[test]
fn locate_skips_strongholds_the_biome_tag_rejects() -> Result<(), &'static str> {
    let _tags = built_in_tags();
    let vanilla = Arc::new(VanillaGenerator::new(
        Seed(SEED as u64),
        Dimension::OVERWORLD,
    ));
    let generator = WorldGenerator::Noise(vanilla.clone());
    // Waits for the ring search, which `find_nearest_structure` reports as pending.
    vanilla.global_structure_cache.get_stronghold_chunks();
    let locate = || {
        let placements = [&StructureSet::STRONGHOLDS.placement];
        match find_nearest_structure(BlockPos::new(0, 0, 0), &placements, 100, &generator) {
            StructureSearch::Found(pos) => {
                let biome = vanilla.sample_biome_id(pos.0.x, pos.0.y, pos.0.z);
                Ok((pos, u16::from(biome)))
            }
            _ => Err("no stronghold found"),
        }
    };
    let (nearest, rejected) = locate()?;

    // A data pack takes the biome of the nearest stronghold out of the structure's tag.
    let ids: Vec<u16> = ProtoChunk::structure_biomes(StructureKeys::Stronghold)
        .iter()
        .copied()
        .filter(|&id| id != rejected)
        .collect();
    let tag = ResolvedTag {
        values: Vec::new(),
        ids,
    };
    loaded_tags::load(HashMap::from([(
        RegistryKey::WorldgenBiome,
        BTreeMap::from([("minecraft:has_structure/stronghold".to_owned(), tag)]),
    )]));

    let (found, biome) = locate()?;
    assert_ne!(found, nearest);
    assert_ne!(biome, rejected);

    // Without the pack, the chunks there still generate the stronghold.
    loaded_tags::load(HashMap::new());
    assert_eq!(locate()?.0, nearest);
    assert!(has_piece_in_column(
        &generator,
        nearest,
        StructureKeys::Stronghold
    ));
    Ok(())
}

/// Whether chunk generation puts a piece of `key` near the corner of the chunk at `pos`.
fn has_piece_in_column(generator: &WorldGenerator, pos: BlockPos, key: StructureKeys) -> bool {
    let dimension = Dimension::OVERWORLD;
    (dimension.min_y..dimension.min_y + dimension.height)
        .any(|y| generator.has_structure_piece_at(pos.add(4, y, 4), &[key]))
}

#[test]
fn a_search_does_not_decide_what_chunks_generate_after_a_reload() -> Result<(), &'static str> {
    let _tags = built_in_tags();
    let key = StructureKeys::DesertPyramid;
    let new_world = || {
        let seed = Seed(SEED as u64);
        WorldGenerator::Noise(Arc::new(VanillaGenerator::new(seed, Dimension::OVERWORLD)))
    };
    let locate = |generator: &WorldGenerator, origin, radius| {
        let set = &StructureSet::DESERT_PYRAMIDS;
        find_nearest_structure_start(origin, set, &[key], radius, generator).map(|(pos, _)| pos)
    };
    let pyramid = locate(&new_world(), BlockPos::new(0, 0, 0), 100).ok_or("no pyramid found")?;

    // A data pack takes every biome out of the structure's tag while someone searches for it.
    let generator = new_world();
    loaded_tags::load(HashMap::from([(
        RegistryKey::WorldgenBiome,
        BTreeMap::from([(
            "minecraft:has_structure/desert_pyramid".to_owned(),
            ResolvedTag::default(),
        )]),
    )]));
    assert_eq!(locate(&generator, pyramid, 0), None);

    loaded_tags::load(HashMap::new());
    assert_eq!(locate(&generator, pyramid, 0), Some(pyramid));
    assert!(has_piece_in_column(&generator, pyramid, key));
    Ok(())
}

#[test]
fn a_search_checks_the_biomes_around_a_monument_again_after_a_reload() -> Result<(), &'static str> {
    let _tags = built_in_tags();
    let generator = WorldGenerator::Noise(Arc::new(VanillaGenerator::new(
        Seed(SEED as u64),
        Dimension::OVERWORLD,
    )));
    let locate = |origin, radius| {
        let set = &StructureSet::OCEAN_MONUMENTS;
        let keys = [StructureKeys::Monument];
        find_nearest_structure_start(origin, set, &keys, radius, &generator).map(|(pos, _)| pos)
    };
    let monument = locate(BlockPos::new(0, 0, 0), 100).ok_or("no monument found")?;

    // The structure's own tag stays; the one for the biomes around it is gone.
    let tag = ResolvedTag {
        values: Vec::new(),
        ids: ProtoChunk::structure_biomes(StructureKeys::Monument).to_vec(),
    };
    loaded_tags::load(HashMap::from([(
        RegistryKey::WorldgenBiome,
        BTreeMap::from([("minecraft:has_structure/ocean_monument".to_owned(), tag)]),
    )]));
    assert_eq!(locate(monument, 0), None);
    loaded_tags::load(HashMap::new());
    Ok(())
}
