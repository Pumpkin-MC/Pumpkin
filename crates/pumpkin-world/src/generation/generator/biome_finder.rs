use pumpkin_data::chunk::Biome;
use pumpkin_util::math::position::BlockPos;
use std::collections::HashSet;
use std::hash::BuildHasher;

use crate::biome::BiomeSupplier;
use crate::generation::biome_coords;
use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;

use super::{StructureQueryFailed, WorldGenerator};

/// Finds the closest position whose sampled biome id is contained in
/// `targets`, mirroring vanilla's `BiomeSource.findClosestBiome3d`.
///
/// The search spirals outwards from `origin` ring by ring in steps of
/// `horizontal_step` blocks up to `horizontal_radius`, probing each column at
/// y levels spreading out from the origin y in steps of `vertical_step`
/// (staying within the dimension's build height). The first match wins, which
/// approximates the nearest one just like vanilla.
///
/// Returns the block position of the sample point plus the raw ID of the
/// biome found there, which can be a runtime biome in plugin generated worlds.
#[must_use]
pub fn find_closest_biome_3d<S: BuildHasher>(
    world_gen: &WorldGenerator,
    origin: BlockPos,
    targets: &HashSet<u8, S>,
    horizontal_radius: i32,
    horizontal_step: i32,
    vertical_step: i32,
) -> Option<(BlockPos, u8)> {
    let (vanilla, custom) = match world_gen {
        WorldGenerator::Flat(flat) => {
            let name = flat.biome.strip_prefix("minecraft:").unwrap_or(&flat.biome);
            let biome = Biome::from_name(name).unwrap_or(&Biome::PLAINS);
            return targets.contains(&biome.id).then_some((origin, biome.id));
        }
        WorldGenerator::Noise(generator) => (Some(generator.as_ref()), None),
        WorldGenerator::Custom(generator) => (None, Some(generator.as_ref())),
        // A structure query cannot tell how an overlay edits the previous phase's output.
        WorldGenerator::Hybrid(hybrid)
            if hybrid.has_biome_overlay() || hybrid.phases.biomes.is_skip() =>
        {
            return None;
        }
        WorldGenerator::Hybrid(hybrid) => (hybrid.vanilla.as_deref(), hybrid.biome_base()),
    };
    // A missing query gives no information about which cells the generator replaced.
    if custom.is_some_and(|generator| !generator.supports_biome_query()) {
        return None;
    }
    // Only a custom query can produce IDs outside the vanilla source's possible biomes.
    if custom.is_none() {
        let possible = &vanilla?.possible_biomes;
        if !targets.iter().any(|id| possible.contains(&u16::from(*id))) {
            return None;
        }
    }

    let mut noise = vanilla.map(|generator| {
        (
            &generator.biome_supplier,
            MultiNoiseSampler::generate(&generator.base_router.multi_noise),
        )
    });
    let dimension = world_gen.dimension();
    let ys = out_from_origin(
        origin.0.y,
        dimension.min_y + 1,
        dimension.min_y + dimension.height,
        vertical_step,
    );
    search_rings(
        origin,
        targets,
        (horizontal_radius, horizontal_step),
        &ys,
        &mut |x, y, z| {
            if let Some(generator) = custom
                && let Some(id) = generator.biome_id_at(x, y, z)?
            {
                return Ok(Some(id));
            }
            Ok(noise.as_mut().map(|(supplier, sampler)| {
                supplier
                    .biome(
                        biome_coords::from_block(x),
                        biome_coords::from_block(y),
                        biome_coords::from_block(z),
                        sampler,
                    )
                    .id
            }))
        },
    )
    .ok()
    .flatten()
}

/// Probes the columns of square rings around `origin`, nearest ring first, at each of `ys`.
/// Stops at the first failed query, since the next ones would most likely fail too.
fn search_rings<S: BuildHasher>(
    origin: BlockPos,
    targets: &HashSet<u8, S>,
    (horizontal_radius, horizontal_step): (i32, i32),
    ys: &[i32],
    biome_at: &mut dyn FnMut(i32, i32, i32) -> Result<Option<u8>, StructureQueryFailed>,
) -> Result<Option<(BlockPos, u8)>, StructureQueryFailed> {
    let mut check_column = |x: i32, z: i32| {
        for &y in ys {
            if let Some(id) = biome_at(x, y, z)?.filter(|id| targets.contains(id)) {
                return Ok(Some((BlockPos::new(x, y, z), id)));
            }
        }
        Ok(None)
    };

    let rings = horizontal_radius / horizontal_step;
    for radius in 0..=rings {
        if radius == 0 {
            if let Some(found) = check_column(origin.0.x, origin.0.z)? {
                return Ok(Some(found));
            }
            continue;
        }

        // Perimeter of the square ring at Chebyshev distance `radius`.
        for dx in -radius..=radius {
            for dz in [-radius, radius] {
                let x = origin.0.x + dx * horizontal_step;
                let z = origin.0.z + dz * horizontal_step;
                if let Some(found) = check_column(x, z)? {
                    return Ok(Some(found));
                }
            }
        }
        for dz in (1 - radius)..radius {
            for dx in [-radius, radius] {
                let x = origin.0.x + dx * horizontal_step;
                let z = origin.0.z + dz * horizontal_step;
                if let Some(found) = check_column(x, z)? {
                    return Ok(Some(found));
                }
            }
        }
    }

    Ok(None)
}

/// Y levels to probe, ordered outwards from `origin` (upwards first) and
/// clamped to `[min, max]`, mirroring vanilla's `Mth.outFromOrigin`.
fn out_from_origin(origin: i32, min: i32, max: i32, step: i32) -> Vec<i32> {
    let start = origin.clamp(min, max);
    let mut ys = vec![start];
    let mut distance = step;
    loop {
        let up = start + distance;
        let down = start - distance;
        if up > max && down < min {
            break;
        }
        if up <= max {
            ys.push(up);
        }
        if down >= min {
            ys.push(down);
        }
        distance += step;
    }
    ys
}

#[cfg(test)]
mod test {
    use pumpkin_data::chunk::Biome;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::world_seed::Seed;
    use rustc_hash::FxHashSet;

    use super::super::flat::FlatGenerator;
    use super::super::{
        CustomChunkGenerator, GeneratorInit, GeneratorPhases, HybridChunkGenerator, PhaseMode,
        StructureQueryFailed, VanillaGenerator, WorldGenerator,
    };
    use super::{find_closest_biome_3d, out_from_origin};

    fn targets(biomes: &[&Biome]) -> FxHashSet<u8> {
        biomes.iter().map(|biome| biome.id).collect()
    }

    #[test]
    fn y_levels_spread_outwards() {
        assert_eq!(
            out_from_origin(64, -63, 320, 64),
            vec![64, 128, 0, 192, 256, 320]
        );
        // Origin outside the bounds gets clamped first.
        assert_eq!(out_from_origin(-500, -63, 320, 200), vec![-63, 137]);
    }

    #[test]
    fn finds_known_biome() {
        // Seed 13579 has a desert around block (-96, 4, 32); see
        // `biome::test::biome_desert`.
        let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
            Seed(13579),
            Dimension::OVERWORLD,
        )));

        let (pos, biome) = find_closest_biome_3d(
            &world_gen,
            BlockPos::new(-96, 4, 32),
            &targets(&[&Biome::DESERT]),
            6400,
            32,
            64,
        )
        .expect("a desert should be within range");
        assert_eq!(biome, Biome::DESERT.id);
        assert_eq!(pos, BlockPos::new(-96, 4, 32));
    }

    #[test]
    fn hybrid_delegates_only_unmodified_samples() {
        struct PartialBiomes {
            supports_query: bool,
        }
        impl CustomChunkGenerator for PartialBiomes {
            fn dimension(&self) -> &Dimension {
                &Dimension::OVERWORLD
            }
            fn seed(&self) -> u64 {
                13579
            }
            fn supports_biome_query(&self) -> bool {
                self.supports_query
            }
            fn biome_id_at(
                &self,
                x: i32,
                _: i32,
                _: i32,
            ) -> Result<Option<u8>, StructureQueryFailed> {
                match x {
                    -96 => Ok(None),
                    -64 => Ok(Some(Biome::CRIMSON_FOREST.id)),
                    _ => Err(StructureQueryFailed),
                }
            }
        }

        let world_gen = |supports_query| {
            WorldGenerator::Hybrid(Box::new(HybridChunkGenerator::new(
                Some(std::sync::Arc::new(VanillaGenerator::new(
                    Seed(13579),
                    Dimension::OVERWORLD,
                ))),
                Some(std::sync::Arc::new(PartialBiomes { supports_query })),
                GeneratorPhases {
                    biomes: PhaseMode::Custom,
                    ..Default::default()
                },
            )))
        };
        let search = |world_gen: &WorldGenerator, x, biome: &Biome| {
            find_closest_biome_3d(
                world_gen,
                BlockPos::new(x, 4, 32),
                &targets(&[biome]),
                0,
                32,
                64,
            )
        };
        assert_eq!(search(&world_gen(false), -96, &Biome::DESERT), None);
        let generator = world_gen(true);
        assert_eq!(
            search(&generator, -96, &Biome::DESERT),
            Some((BlockPos::new(-96, 4, 32), Biome::DESERT.id))
        );
        assert_eq!(
            search(&generator, -64, &Biome::CRIMSON_FOREST),
            Some((BlockPos::new(-64, 4, 32), Biome::CRIMSON_FOREST.id))
        );
        // The same vanilla biome cell as -96, but the worker failed here.
        assert_eq!(search(&generator, -95, &Biome::DESERT), None);
    }

    #[test]
    fn searches_the_configured_biome_source() {
        let source = crate::world_info::BiomeSource::Fixed {
            biome: "minecraft:the_void".to_string(),
            biome_type: "minecraft:fixed".to_string(),
        };
        let world_gen = WorldGenerator::Noise(std::sync::Arc::new(
            VanillaGenerator::new_with_all_settings(
                Seed(13579),
                Dimension::OVERWORLD,
                None,
                Some(&source),
                None,
            ),
        ));
        let search = |biome: &Biome| {
            find_closest_biome_3d(
                &world_gen,
                BlockPos::new(-96, 4, 32),
                &targets(&[biome]),
                64,
                32,
                64,
            )
        };

        assert!(search(&Biome::DESERT).is_none());
        assert_eq!(
            search(&Biome::THE_VOID).map(|(_, biome)| biome),
            Some(Biome::THE_VOID.id)
        );
    }

    #[test]
    fn short_circuits_impossible_dimension_biomes() {
        let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
            Seed(13579),
            Dimension::OVERWORLD,
        )));

        // A nether biome can never generate in the overworld; this must
        // return without scanning the whole search radius.
        assert!(
            find_closest_biome_3d(
                &world_gen,
                BlockPos::new(0, 64, 0),
                &targets(&[&Biome::CRIMSON_FOREST]),
                6400,
                32,
                64,
            )
            .is_none()
        );
    }

    #[test]
    fn flat_world_has_a_single_fixed_biome() {
        let world_gen = WorldGenerator::Flat(Box::new(FlatGenerator::new(
            Seed(0),
            Dimension::OVERWORLD,
            Vec::new(),
            "minecraft:plains".to_string(),
        )));

        let origin = BlockPos::new(17, 64, -3);
        let (pos, biome) = find_closest_biome_3d(
            &world_gen,
            origin,
            &targets(&[&Biome::PLAINS]),
            6400,
            32,
            64,
        )
        .expect("the flat biome is everywhere");
        assert_eq!(biome, Biome::PLAINS.id);
        assert_eq!(pos, origin);

        assert!(
            find_closest_biome_3d(
                &world_gen,
                origin,
                &targets(&[&Biome::DESERT]),
                6400,
                32,
                64
            )
            .is_none()
        );
    }
}
