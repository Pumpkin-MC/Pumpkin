//! Height and biome samplers that read from a hybrid world's base generator when it answers,
//! so vanilla structures land on the terrain that generator makes.

use pumpkin_data::{Block, BlockState, chunk::Biome};
use rustc_hash::FxHashMap;
use std::cell::Cell;

use super::{CustomChunkGenerator, VanillaGenerator};
use crate::biome::BiomeSupplier;
use crate::generation::noise::router::multi_noise_sampler::MultiNoiseSampler;
use crate::generation::structure::height_sampler::NoiseHeightSampler;
use crate::generation::structure::structures::HeightSampler;

pub struct BaseHeightSampler<'a> {
    vanilla: NoiseHeightSampler<'a>,
    generator: &'a VanillaGenerator,
    base: Option<&'a dyn CustomChunkGenerator>,
    failed: &'a Cell<bool>,
    surfaces: FxHashMap<(i32, i32), Option<i32>>,
}

impl<'a> BaseHeightSampler<'a> {
    pub fn new(
        generator: &'a VanillaGenerator,
        base: Option<&'a dyn CustomChunkGenerator>,
        failed: &'a Cell<bool>,
    ) -> Self {
        Self {
            vanilla: NoiseHeightSampler::new(generator),
            generator,
            base,
            failed,
            surfaces: FxHashMap::default(),
        }
    }

    fn surface(&mut self, x: i32, z: i32) -> Option<i32> {
        let base = self.base?;
        let dimension = &self.generator.dimension;
        // One below the bottom marks an empty column; anything outside the dimension falls back.
        let valid = dimension.min_y - 1..dimension.min_y + dimension.height;
        *self.surfaces.entry((x, z)).or_insert_with(|| {
            base.structure_surface(x, z)
                .unwrap_or_else(|_| {
                    self.failed.set(true);
                    None
                })
                .filter(|top| valid.contains(top))
        })
    }
}

impl HeightSampler for BaseHeightSampler<'_> {
    fn estimate_height(&mut self, block_x: i32, block_z: i32) -> i32 {
        match self.surface(block_x, block_z) {
            Some(top) => top + 1,
            None => self.vanilla.estimate_height(block_x, block_z),
        }
    }

    fn estimate_ocean_floor_height(&mut self, block_x: i32, block_z: i32) -> i32 {
        self.surface(block_x, block_z)
            .unwrap_or_else(|| self.vanilla.estimate_ocean_floor_height(block_x, block_z))
    }

    fn sample_column_block(
        &mut self,
        block_x: i32,
        block_z: i32,
        y: i32,
    ) -> Option<&'static BlockState> {
        let Some(top) = self.surface(block_x, block_z) else {
            return self.vanilla.sample_column_block(block_x, block_z, y);
        };
        // Workers only report a surface, so the column below it reads as the default block.
        Some(if y <= top {
            self.generator.default_block
        } else {
            Block::AIR.default_state
        })
    }
}

pub struct BaseBiomeSupplier<'a> {
    vanilla: &'a dyn BiomeSupplier,
    base: Option<&'a dyn CustomChunkGenerator>,
    failed: &'a Cell<bool>,
}

impl<'a> BaseBiomeSupplier<'a> {
    pub fn new(
        generator: &'a VanillaGenerator,
        base: Option<&'a dyn CustomChunkGenerator>,
        failed: &'a Cell<bool>,
    ) -> Self {
        Self {
            vanilla: &generator.biome_supplier,
            base,
            failed,
        }
    }
}

impl BiomeSupplier for BaseBiomeSupplier<'_> {
    fn biome(&self, x: i32, y: i32, z: i32, noise: &mut MultiNoiseSampler<'_>) -> &'static Biome {
        // Biome coordinates are quarter blocks; ask for the center of the cell.
        self.base
            .and_then(|base| {
                base.structure_biome((x << 2) + 2, (y << 2) + 2, (z << 2) + 2)
                    .unwrap_or_else(|_| {
                        self.failed.set(true);
                        None
                    })
            })
            .unwrap_or_else(|| self.vanilla.biome(x, y, z, noise))
    }
}
