//! In a file of its own, as the loaded tags are shared by the whole test process.

use std::collections::{BTreeMap, HashMap};

use pumpkin_data::{
    dimension::Dimension,
    loaded_tags,
    noise_router::BaseNoiseRouters,
    structures::{ConcentricRingsStructurePlacement, StructurePlacementType, StructureSet},
    tag::RegistryKey,
};
use pumpkin_world::generation::{
    GlobalRandomConfig, noise::router::proto_noise_router::ProtoNoiseRouters,
    structure::placement::GlobalStructureCache,
};

const SEED: i64 = 0;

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
