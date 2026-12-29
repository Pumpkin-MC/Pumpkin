use pumpkin_data::chunk::Biome;
use pumpkin_util::math::position::BlockPos;
use std::collections::HashSet;
use std::hash::BuildHasher;

use crate::biome::BiomeSupplier;
use crate::generation::biome_coords;
use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;

use super::{StructureQueryFailed, VanillaGenerator, WorldGenerator};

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
    let search = |min_y: i32,
                  max_y: i32,
                  biome_at: &mut dyn FnMut(
        i32,
        i32,
        i32,
    ) -> Result<Option<u8>, StructureQueryFailed>| {
        search_rings(
            origin,
            targets,
            (horizontal_radius, horizontal_step),
            &out_from_origin(origin.0.y, min_y, max_y, vertical_step),
            biome_at,
        )
        .ok()
        .flatten()
    };
    // Plugin generators sample their biomes through the worker's biome query.
    let custom = |generator: &dyn super::CustomChunkGenerator| {
        let dimension = generator.dimension();
        // `level.getMinY() + 1` to `level.getMaxY() + 1` in vanilla.
        let min_y = dimension.min_y + 1;
        search(min_y, dimension.min_y + dimension.height, &mut |x, y, z| {
            generator.biome_id_at(x, y, z)
        })
    };
    match world_gen {
        WorldGenerator::Flat(flat) => {
            // Superflat worlds use a single fixed biome everywhere, matching
            // the resolution in `FlatGenerator::step_to_biomes`.
            let name = flat.biome.strip_prefix("minecraft:").unwrap_or(&flat.biome);
            let biome = Biome::from_name(name).unwrap_or(&Biome::PLAINS);
            targets.contains(&biome.id).then_some((origin, biome.id))
        }
        WorldGenerator::Noise(generator) => find_in_noise_world(generator, targets, search),
        WorldGenerator::Hybrid(hybrid) if hybrid.uses_vanilla_biomes_only() => hybrid
            .vanilla
            .as_deref()
            .and_then(|generator| find_in_noise_world(generator, targets, search)),
        // Overlays can only be asked for their biomes by generating a whole chunk.
        WorldGenerator::Hybrid(hybrid) if hybrid.has_biome_overlay() => None,
        WorldGenerator::Hybrid(hybrid) => hybrid.biome_base().and_then(custom),
        WorldGenerator::Custom(generator) => custom(generator.as_ref()),
    }
}

fn find_in_noise_world<S: BuildHasher>(
    generator: &VanillaGenerator,
    targets: &HashSet<u8, S>,
    search: impl Fn(
        i32,
        i32,
        &mut dyn FnMut(i32, i32, i32) -> Result<Option<u8>, StructureQueryFailed>,
    ) -> Option<(BlockPos, u8)>,
) -> Option<(BlockPos, u8)> {
    // Vanilla intersects the request with `BiomeSource#possibleBiomes` first,
    // so asking for a biome that cannot generate in this dimension returns
    // immediately instead of scanning the whole search radius.
    if !targets
        .iter()
        .any(|id| generator.possible_biomes.contains(&u16::from(*id)))
    {
        return None;
    }

    let supplier = &generator.biome_supplier;
    let mut sampler = MultiNoiseSampler::generate(&generator.base_router.multi_noise);

    // `level.getMinY() + 1` to `level.getMaxY() + 1` in vanilla.
    let min_y = i32::from(generator.settings.shape.min_y) + 1;
    let max_y =
        i32::from(generator.settings.shape.min_y) + i32::from(generator.settings.shape.height);
    search(min_y, max_y, &mut |x, y, z| {
        Ok(Some(
            supplier
                .biome(
                    biome_coords::from_block(x),
                    biome_coords::from_block(y),
                    biome_coords::from_block(z),
                    &mut sampler,
                )
                .id,
        ))
    })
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
    use super::super::{GeneratorInit, VanillaGenerator, WorldGenerator};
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
