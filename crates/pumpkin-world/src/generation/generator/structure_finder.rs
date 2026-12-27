use pumpkin_data::structures::{
    ConcentricRingsStructurePlacement, RandomSpreadStructurePlacement, StructureKeys,
    StructurePlacement, StructurePlacementType, StructureSet,
};
use pumpkin_util::math::{floor_div, position::BlockPos};

use crate::generation::structure::placement::{
    GlobalStructureCache, StrongholdLayout, get_structure_chunk_in_region,
};

use super::WorldGenerator;

/// Returns the index into `StructureSet::ALL`. The sets are constants without stable addresses.
#[must_use]
pub fn structure_set_containing(key: StructureKeys) -> Option<usize> {
    StructureSet::ALL
        .iter()
        .position(|set| set.structures.iter().any(|entry| entry.structure == key))
}

/// Block-level position of a found structure plus squared distance from the
/// search origin, used internally to track the running nearest candidate.
#[derive(Debug, Clone)]
pub struct FoundStructure {
    pub pos: BlockPos,
    pub distance_sq: f64,
}

/// Finds the block position of the nearest structure whose placement is listed
/// in `placements`, within `max_search_radius` chunk-region rings.
///
/// Mirrors the two-pass logic in vanilla's
/// `ChunkGenerator.findNearestMapStructure`:
///
/// 1. **Concentric-rings** placements (strongholds) are resolved in one pass
///    from the pre-computed [`GlobalStructureCache`].
/// 2. **Random-spread** placements are searched ring-by-ring outward, stopping
///    at the first radius that produces any result.
///
/// The best candidate from both passes is returned.
///
/// Returns [`StructureSearch::Pending`] while the stronghold positions are still
/// being computed, so the caller can retry instead of reporting a wrong result.
#[must_use]
pub fn find_nearest_structure(
    origin: BlockPos,
    placements: &[&StructurePlacement],
    max_search_radius: i32,
    generator: &WorldGenerator,
) -> StructureSearch {
    let Some(global_cache) = generator.global_structure_cache() else {
        return StructureSearch::NotFound;
    };
    let world_seed = generator.seed() as i64;
    if placements.is_empty() {
        return StructureSearch::NotFound;
    }

    let mut nearest: Option<FoundStructure> = None;

    // ── Pass 1: Concentric-rings (strongholds) ──────────────────────────────
    for p in placements {
        if let StructurePlacementType::ConcentricRings(rings) = &p.placement_type {
            match find_nearest_concentric(origin, rings, global_cache, generator) {
                ConcentricSearch::Pending => return StructureSearch::Pending,
                ConcentricSearch::Done(Some(found))
                    if nearest
                        .as_ref()
                        .is_none_or(|n| found.distance_sq < n.distance_sq) =>
                {
                    nearest = Some(found);
                }
                ConcentricSearch::Done(_) => {}
            }
        }
    }

    let random_spread: Vec<(&RandomSpreadStructurePlacement, u32)> = placements
        .iter()
        .filter_map(|p| {
            if let StructurePlacementType::RandomSpread(r) = &p.placement_type {
                Some((r, p.salt))
            } else {
                None
            }
        })
        .collect();

    if !random_spread.is_empty() {
        let chunk_origin_x = origin.0.x >> 4;
        let chunk_origin_z = origin.0.z >> 4;

        'radius: for radius in 0..=max_search_radius {
            for (placement, salt) in &random_spread {
                if let Some(found) = find_nearest_random_spread_at_radius(
                    origin,
                    chunk_origin_x,
                    chunk_origin_z,
                    radius,
                    world_seed,
                    placement,
                    *salt,
                ) {
                    if nearest
                        .as_ref()
                        .is_none_or(|n| found.distance_sq < n.distance_sq)
                    {
                        nearest = Some(found);
                    }
                    break 'radius;
                }
            }
        }
    }

    nearest.map_or(StructureSearch::NotFound, |f| StructureSearch::Found(f.pos))
}

/// Result of [`find_nearest_structure`].
#[derive(Debug, Clone)]
pub enum StructureSearch {
    Found(BlockPos),
    NotFound,
    Pending,
}

/// Finds the nearest candidate that actually produces one of `target_structures`.
///
/// Returns the position along with which of the targets was found. Explorer maps
/// and `/locate structure` use this instead of pointing at a placement-only
/// candidate whose biome may reject the requested structure.
#[must_use]
pub fn find_nearest_structure_start(
    origin: BlockPos,
    structure_set: &StructureSet,
    target_structures: &[StructureKeys],
    max_search_radius: i32,
    generator: &WorldGenerator,
) -> Option<(BlockPos, StructureKeys)> {
    search_structure_starts(
        origin,
        &[(structure_set, target_structures)],
        max_search_radius,
        generator,
        false,
    )
}

/// Searches every placement at each radius before advancing to the next ring.
#[must_use]
pub fn find_nearest_structure_start_in_sets(
    origin: BlockPos,
    searches: &[(&StructureSet, &[StructureKeys])],
    max_search_radius: i32,
    generator: &WorldGenerator,
) -> Option<(BlockPos, StructureKeys)> {
    search_structure_starts(origin, searches, max_search_radius, generator, true)
}

fn search_structure_starts(
    origin: BlockPos,
    searches: &[(&StructureSet, &[StructureKeys])],
    max_search_radius: i32,
    generator: &WorldGenerator,
    first_in_each_placement: bool,
) -> Option<(BlockPos, StructureKeys)> {
    generator
        .with_structure_context(|ctx| {
            search_structure_starts_in(
                ctx,
                origin,
                searches,
                max_search_radius,
                first_in_each_placement,
            )
        })
        .flatten()
}

impl<'a> super::StructureContext<'a> {
    /// Whether the ring position `pos` holds a stronghold: only its biome can reject it.
    /// Caches nothing, so chunks generated after a reload check the tags of that time.
    fn has_stronghold(
        &self,
        pos: BlockPos,
        biome_sampler: &mut Option<
            crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler<'a>,
        >,
    ) -> bool {
        use crate::generation::{
            biome_coords, noise::router::multi_noise_sampler::MultiNoiseSampler,
            proto_chunk::ProtoChunk,
        };
        let key = StructureKeys::Stronghold;
        self.starts
            .is_start(key, pos.0.x >> 4, pos.0.z >> 4)
            .unwrap_or_else(|| {
                let sampler = biome_sampler.get_or_insert_with(|| {
                    MultiNoiseSampler::generate(&self.generator.base_router.multi_noise)
                });
                let biome = self.biome_supplier.biome(
                    biome_coords::from_block(pos.0.x),
                    biome_coords::from_block(pos.0.y),
                    biome_coords::from_block(pos.0.z),
                    sampler,
                );
                ProtoChunk::structure_biomes(key).contains(&u16::from(biome.id))
            })
    }

    fn has_start(
        &mut self,
        key: StructureKeys,
        chunk_x: i32,
        chunk_z: i32,
        biome_sampler: &mut Option<
            crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler<'a>,
        >,
    ) -> bool {
        use crate::generation::{
            noise::router::multi_noise_sampler::MultiNoiseSampler,
            structure::{
                lazily_generate_structure,
                structures::{StructureGeneratorContext, create_chunk_random},
            },
        };
        use pumpkin_data::structures::Structure;
        let noise_generator = self.generator;
        let world_seed = noise_generator.random_config.seed as i64;
        self.starts
            .get_or_compute(key, chunk_x, chunk_z, || {
                let settings = noise_generator.settings;
                let biome_sampler = biome_sampler.get_or_insert_with(|| {
                    MultiNoiseSampler::generate(&noise_generator.base_router.multi_noise)
                });
                let context = StructureGeneratorContext {
                    seed: world_seed,
                    chunk_x,
                    chunk_z,
                    random: create_chunk_random(world_seed, chunk_x, chunk_z),
                    sea_level: settings.sea_level,
                    min_y: (settings.shape.min_y as i32).max(noise_generator.dimension.min_y),
                    height: settings
                        .shape
                        .height
                        .min(noise_generator.dimension.height as u16),
                    height_sampler: Some(&mut *self.height_sampler),
                    structure_key: Some(key),
                };
                lazily_generate_structure(
                    &key,
                    Structure::get(&key),
                    context,
                    self.biome_supplier,
                    biome_sampler,
                )
            })
            .is_some()
    }
}

fn search_structure_starts_in(
    ctx: super::StructureContext<'_>,
    origin: BlockPos,
    searches: &[(&StructureSet, &[StructureKeys])],
    max_search_radius: i32,
    first_in_each_placement: bool,
) -> Option<(BlockPos, StructureKeys)> {
    use crate::generation::{
        proto_chunk::ProtoChunk, structure::placement::should_generate_structure,
    };
    let mut ctx = ctx;
    let noise_generator = ctx.generator;
    let mut biome_sampler = None;
    let chunk_origin_x = origin.0.x >> 4;
    let chunk_origin_z = origin.0.z >> 4;
    let world_seed = noise_generator.random_config.seed as i64;
    let global_cache = &noise_generator.global_structure_cache;

    for radius in 0..=max_search_radius {
        let mut nearest: Option<(FoundStructure, StructureKeys)> = None;
        'placement: for &(structure_set, target_structures) in searches {
            let StructurePlacementType::RandomSpread(placement) =
                &structure_set.placement.placement_type
            else {
                continue;
            };
            let region_origin_x = floor_div(chunk_origin_x, placement.spacing);
            let region_origin_z = floor_div(chunk_origin_z, placement.spacing);
            for region_x_offset in -radius..=radius {
                for region_z_offset in -radius..=radius {
                    if region_x_offset.abs() != radius && region_z_offset.abs() != radius {
                        continue;
                    }
                    let (chunk_x, chunk_z) = get_structure_chunk_in_region(
                        placement,
                        world_seed,
                        region_origin_x + region_x_offset,
                        region_origin_z + region_z_offset,
                        structure_set.placement.salt,
                    );
                    if !should_generate_structure(
                        &structure_set.placement,
                        &noise_generator.structure_calculator,
                        chunk_x,
                        chunk_z,
                        global_cache,
                    ) {
                        continue;
                    }

                    let mut start_at =
                        |key| ctx.has_start(key, chunk_x, chunk_z, &mut biome_sampler);
                    // Like vanilla's `StructureCheck`, look further only where a target can
                    // start at all, so most candidates cost one build as before.
                    if !target_structures.iter().any(|&key| start_at(key)) {
                        continue;
                    }
                    // Chunk generation tries the set's structures in this seeded weighted
                    // order and keeps the first that can start, so that is the only one
                    // here. Fortresses and bastions share `nether_complexes`.
                    let Some(key) = ProtoChunk::weighted_structure_order(
                        structure_set.structures,
                        noise_generator.random_config.seed,
                        chunk_x,
                        chunk_z,
                    )
                    .into_iter()
                    .map(|entry| entry.structure)
                    .find(|&key| start_at(key))
                    .filter(|key| target_structures.contains(key)) else {
                        continue;
                    };
                    // Vanilla getLocatePos: chunkPos.getMinBlockX(), 0, chunkPos.getMinBlockZ()
                    let position = BlockPos::new(chunk_x << 4, 0, chunk_z << 4);
                    let dx = f64::from(position.0.x - origin.0.x);
                    let dz = f64::from(position.0.z - origin.0.z);
                    let found = FoundStructure {
                        pos: position,
                        distance_sq: dx * dx + dz * dz,
                    };
                    if nearest
                        .as_ref()
                        .is_none_or(|(current, _)| found.distance_sq < current.distance_sq)
                    {
                        nearest = Some((found, key));
                    }
                    if first_in_each_placement {
                        continue 'placement;
                    }
                }
            }
        }
        if let Some((found, key)) = nearest {
            return Some((found.pos, key));
        }
    }
    None
}

fn find_nearest_concentric(
    origin: BlockPos,
    // Kept for potential future bounds / distance validation.
    _rings: &ConcentricRingsStructurePlacement,
    global_cache: &GlobalStructureCache,
    generator: &WorldGenerator,
) -> ConcentricSearch {
    if !structure_set_containing(StructureKeys::Stronghold)
        .is_some_and(|index| generator.can_locate_structure(index, StructureKeys::Stronghold))
    {
        return ConcentricSearch::Done(None);
    }
    // No block, callers run in server tasks and the tick, which shutdown waits on
    let strongholds = match global_cache.try_get_stronghold_chunks() {
        StrongholdLayout::Ready(strongholds) => strongholds,
        StrongholdLayout::Pending => return ConcentricSearch::Pending,
        StrongholdLayout::Failed => return ConcentricSearch::Done(None),
    };

    let ox = origin.0.x as f64;
    let oz = origin.0.z as f64;

    let candidates = strongholds.iter().map(|(cx, cz)| {
        // Vanilla getLocatePos: chunkPos.getMinBlockX(), 0, chunkPos.getMinBlockZ()
        let bx = cx << 4;
        let bz = cz << 4;
        let dx = bx as f64 - ox;
        let dz = bz as f64 - oz;
        FoundStructure {
            pos: BlockPos::new(bx, 0, bz),
            distance_sq: dx * dx + dz * dz,
        }
    });
    let compare = |a: &FoundStructure, b: &FoundStructure| a.distance_sq.total_cmp(&b.distance_sq);
    // Vanilla skips rings whose start is rejected: a data pack can narrow the stronghold's biomes.
    let unchecked = match generator {
        WorldGenerator::Noise(_) => false,
        WorldGenerator::Hybrid(h) => {
            !h.uses_vanilla_structures() && h.biome_base().is_none() && h.terrain_base().is_none()
        }
        WorldGenerator::Flat(_) | WorldGenerator::Custom(_) => true,
    };
    if unchecked {
        return ConcentricSearch::Done(candidates.min_by(compare));
    }
    let mut candidates: Vec<_> = candidates.collect();
    candidates.sort_by(compare);
    let found = generator
        .with_structure_context(|ctx| {
            let mut sampler = None;
            candidates
                .into_iter()
                .find(|candidate| ctx.has_stronghold(candidate.pos, &mut sampler))
        })
        .flatten();
    ConcentricSearch::Done(found)
}

/// Outcome of a stronghold lookup: the ring positions may still be computing.
enum ConcentricSearch {
    Pending,
    Done(Option<FoundStructure>),
}

fn find_nearest_random_spread_at_radius(
    origin: BlockPos,
    chunk_origin_x: i32,
    chunk_origin_z: i32,
    radius: i32,
    world_seed: i64,
    placement: &RandomSpreadStructurePlacement,
    salt: u32,
) -> Option<FoundStructure> {
    let spacing = placement.spacing;
    let ox = origin.0.x as f64;
    let oz = origin.0.z as f64;

    let mut best: Option<FoundStructure> = None;

    for rx_off in -radius..=radius {
        for rz_off in -radius..=radius {
            if rx_off.abs() != radius && rz_off.abs() != radius {
                continue;
            }

            let rx = floor_div(chunk_origin_x, spacing) + rx_off;
            let rz = floor_div(chunk_origin_z, spacing) + rz_off;

            let (struct_cx, struct_cz) =
                get_structure_chunk_in_region(placement, world_seed, rx, rz, salt);

            // Vanilla getLocatePos: chunkPos.getMinBlockX(), 0, chunkPos.getMinBlockZ()
            let bx = struct_cx << 4;
            let bz = struct_cz << 4;
            let dx = bx as f64 - ox;
            let dz = bz as f64 - oz;
            let dist_sq = dx * dx + dz * dz;

            if best.as_ref().is_none_or(|b| dist_sq < b.distance_sq) {
                best = Some(FoundStructure {
                    pos: BlockPos::new(bx, 0, bz),
                    distance_sq: dist_sq,
                });
            }
        }
    }

    best
}

#[cfg(test)]
mod test {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::structures::{StructureKeys, StructureSet};
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::world_seed::Seed;

    use super::super::{GeneratorInit, VanillaGenerator, WorldGenerator};
    use super::find_nearest_structure_start;
    use crate::generation::proto_chunk::ProtoChunk;

    /// Fortresses share `nether_complexes` with bastions, so a hit has to be a
    /// chunk where chunk generation really starts a fortress. The search starts
    /// on a bastion (chunk 11, -14 with seed 0) that a fortress could also have
    /// claimed. The chunk is built with a second generator so locate's cached
    /// starts can't answer for it.
    #[test]
    fn nether_fortress_is_where_chunk_generation_starts_one() {
        let nether = || {
            WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
                Seed(0),
                Dimension::THE_NETHER,
            )))
        };
        let locate_gen = nether();
        let chunk_gen = nether();
        let WorldGenerator::Noise(generator) = &chunk_gen else {
            unreachable!()
        };

        let (pos, key) = find_nearest_structure_start(
            BlockPos::new(11 * 16, 64, -14 * 16),
            &StructureSet::NETHER_COMPLEXES,
            &[StructureKeys::Fortress],
            100,
            &locate_gen,
        )
        .expect("a fortress should be within range");
        assert_eq!(key, StructureKeys::Fortress);

        let mut chunk = ProtoChunk::new(pos.0.x >> 4, pos.0.z >> 4, &chunk_gen);
        chunk.step_to_biomes(generator);
        chunk.set_structure_starts(generator);
        assert!(
            chunk.has_structure(StructureKeys::Fortress),
            "no fortress starts in the chunk at {pos:?}"
        );
    }

    /// An overlay turns a vanilla world into a hybrid one, which must still find what the
    /// vanilla world finds.
    #[test]
    fn overlays_keep_structures_locatable() {
        struct Overlay;

        impl super::super::CustomChunkGenerator for Overlay {
            fn dimension(&self) -> &Dimension {
                &Dimension::THE_NETHER
            }

            fn seed(&self) -> u64 {
                0
            }
        }

        let vanilla = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
            Seed(0),
            Dimension::THE_NETHER,
        )));
        let Some(hybrid) = super::super::HybridChunkGenerator::from_world_generator(&vanilla)
        else {
            unreachable!()
        };
        let (hybrid, _) = hybrid.with_overlay(
            0,
            None,
            std::sync::Arc::new(Overlay),
            super::super::OverlayPhases::default(),
        );
        let hybrid = WorldGenerator::Hybrid(Box::new(hybrid));

        let locate = |generator| {
            find_nearest_structure_start(
                BlockPos::new(11 * 16, 64, -14 * 16),
                &StructureSet::NETHER_COMPLEXES,
                &[StructureKeys::Fortress],
                100,
                generator,
            )
        };
        let found = locate(&hybrid);
        assert!(found.is_some());
        assert_eq!(found, locate(&vanilla));
    }
}
