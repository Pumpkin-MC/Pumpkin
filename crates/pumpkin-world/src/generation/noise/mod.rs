pub mod aquifer_sampler;
pub mod ore_sampler;
pub mod perlin;
pub mod router;

use pumpkin_data::{Block, BlockState, noise_settings::GenerationShapeConfig};
use pumpkin_util::{math::vector3::Vector3, random::xoroshiro128::XoroshiroSplitter};

use crate::generation::{
    noise::{
        aquifer_sampler::{
            AquiferSampler, AquiferSamplerImpl, SeaLevelAquiferSampler, WorldAquiferSampler,
        },
        ore_sampler::OreVeinSampler,
    },
    proto_chunk::StandardChunkFluidLevelSampler,
    section_coords,
};

use super::{
    GlobalRandomConfig,
    noise::router::{
        chunk_density_function::ChunkNoiseFunctionBuilderOptions,
        chunk_noise_router::ChunkNoiseRouter,
        density_volume::{DensityBuffer, DensityVolume},
        proto_noise_router::ProtoNoiseRouter,
        surface_height_sampler::SurfaceHeightEstimateSampler,
    },
};

pub const LAVA_BLOCK: Block = Block::LAVA;
pub const WATER_BLOCK: Block = Block::WATER;

pub const CHUNK_DIM: u8 = 16;

pub struct VeinSample {
    pub toggle: f32,
    pub ridged: f32,
}

pub struct ChunkDensities {
    pub density: DensityBuffer,
    veins: Option<(DensityVolume, [DensityBuffer; 2])>,
}

impl ChunkDensities {
    #[inline]
    #[must_use]
    pub const fn has_veins(&self) -> bool {
        self.veins.is_some()
    }

    #[inline]
    #[must_use]
    pub fn vein_sample_at(&self, block_x: i32, block_y: i32, block_z: i32) -> Option<VeinSample> {
        let (vein_volume, [toggle, ridged]) = self.veins.as_ref()?;
        let index = vein_volume.index_of_block(block_x, block_y, block_z)?;
        Some(VeinSample {
            toggle: toggle[index],
            ridged: ridged[index],
        })
    }
}

pub enum BlockStateSampler {
    Aquifer(AquiferSampler),
    Ore(OreVeinSampler),
}

impl BlockStateSampler {
    pub fn sample(
        &mut self,
        router: &mut ChunkNoiseRouter,
        ore_random_deriver: &XoroshiroSplitter,
        pos: &Vector3<i32>,
        density: f32,
        veins: Option<&VeinSample>,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> Option<&'static BlockState> {
        match self {
            Self::Aquifer(aquifer) => aquifer.apply(router, pos, density, height_estimator).0,
            Self::Ore(ore) => {
                veins.and_then(|veins| ore.sample(router, ore_random_deriver, pos, veins))
            }
        }
    }
}

pub struct ChainedBlockStateSampler {
    pub(crate) samplers: Box<[BlockStateSampler]>,
}

impl ChainedBlockStateSampler {
    #[must_use]
    pub const fn new(samplers: Box<[BlockStateSampler]>) -> Self {
        Self { samplers }
    }

    fn sample(
        &mut self,
        router: &mut ChunkNoiseRouter,
        ore_random_deriver: &XoroshiroSplitter,
        pos: &Vector3<i32>,
        density: f32,
        veins: Option<&VeinSample>,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> Option<&'static BlockState> {
        for sampler in &mut self.samplers {
            if let Some(state) = sampler.sample(
                router,
                ore_random_deriver,
                pos,
                density,
                veins,
                height_estimator,
            ) {
                return Some(state);
            }
        }
        None
    }
}

pub struct ChunkNoiseGenerator<'a> {
    pub state_sampler: ChainedBlockStateSampler,
    generation_shape: &'a GenerationShapeConfig,
    volume: DensityVolume,
    ore_veins: bool,
    pub router: ChunkNoiseRouter<'a>,
}

impl<'a> ChunkNoiseGenerator<'a> {
    #[expect(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        noise_router_base: &'a ProtoNoiseRouter,
        random_config: &GlobalRandomConfig,
        volume: DensityVolume,
        generation_shape: &'a GenerationShapeConfig,
        level_sampler: StandardChunkFluidLevelSampler,
        aquifers: bool,
        ore_veins: bool,
        beardifier_structures: Vec<
            crate::generation::noise::router::density_function::beardifier::BeardifierStructure,
        >,
        beardifier_junctions: Vec<
            crate::generation::noise::router::density_function::beardifier::BeardifierJunction,
        >,
        affected_box: Option<pumpkin_util::math::block_box::BlockBox>,
    ) -> Self {
        let builder_options = ChunkNoiseFunctionBuilderOptions::new(
            beardifier_structures,
            beardifier_junctions,
            affected_box,
        );

        let aquifer_sampler = if aquifers {
            let section_x = section_coords::block_to_section(volume.min_block_x);
            let section_z = section_coords::block_to_section(volume.min_block_z);
            AquiferSampler::Aquifer(WorldAquiferSampler::new(
                section_x,
                section_z,
                &random_config.aquifer_random_deriver,
                generation_shape.min_y,
                generation_shape.height,
                level_sampler,
            ))
        } else {
            AquiferSampler::SeaLevel(SeaLevelAquiferSampler::new(level_sampler))
        };

        let samplers: Box<[BlockStateSampler]> = if ore_veins {
            Box::new([
                BlockStateSampler::Aquifer(aquifer_sampler),
                BlockStateSampler::Ore(OreVeinSampler),
            ])
        } else {
            Box::new([BlockStateSampler::Aquifer(aquifer_sampler)])
        };
        let state_sampler = ChainedBlockStateSampler::new(samplers);

        let router = if ore_veins {
            ChunkNoiseRouter::generate(noise_router_base, &builder_options)
        } else {
            ChunkNoiseRouter::generate_without_veins(noise_router_base, &builder_options)
        };

        Self {
            state_sampler,
            generation_shape,
            volume,
            ore_veins,
            router,
        }
    }

    #[must_use]
    pub const fn volume(&self) -> &DensityVolume {
        &self.volume
    }

    pub fn aquifer_fast_air_above_y(
        &mut self,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> i32 {
        for sampler in &mut self.state_sampler.samplers {
            if let BlockStateSampler::Aquifer(aquifer) = sampler {
                return aquifer.fast_air_above_y(height_estimator);
            }
        }
        i32::MAX
    }

    pub fn sample_density(&mut self) -> ChunkDensities {
        let mut density = DensityBuffer::acquire(&self.volume);
        self.router.final_density_volume(&mut density, &self.volume);

        let veins = if self.ore_veins {
            let vein_volume = if self.volume.step_block_x == 1
                && self.volume.step_block_y == 1
                && self.volume.step_block_z == 1
            {
                let chunk_min_y = self.volume.min_block_y;
                let chunk_max_y_excl = chunk_min_y + self.volume.size_y as i32;
                let vein_min_y = ore_sampler::vein_type::MIN_Y.max(chunk_min_y);
                let vein_max_y_excl = (ore_sampler::vein_type::MAX_Y + 1).min(chunk_max_y_excl);
                let vein_height = (vein_max_y_excl - vein_min_y).max(0) as usize;
                (vein_height > 0).then(|| {
                    DensityVolume::with_block_step(
                        self.volume.size_x,
                        vein_height,
                        self.volume.size_z,
                        self.volume.min_block_x,
                        vein_min_y,
                        self.volume.min_block_z,
                    )
                })
            } else {
                Some(self.volume)
            };

            vein_volume.and_then(|vein_volume| {
                let mut toggle = DensityBuffer::acquire(&vein_volume);
                self.router.vein_toggle_volume(&mut toggle, &vein_volume);
                // `OreVeinSampler` requires `toggle.abs() + mapped_diff >= 0.4` with
                // `mapped_diff <= 0.0`, so skip `vein_ridged` when no block can qualify.
                toggle.iter().any(|&v| v.abs() >= 0.4).then(|| {
                    let mut ridged = DensityBuffer::acquire(&vein_volume);
                    self.router.vein_ridged_volume(&mut ridged, &vein_volume);
                    (vein_volume, [toggle, ridged])
                })
            })
        } else {
            None
        };
        ChunkDensities { density, veins }
    }

    pub fn sample_block_state(
        &mut self,
        ore_random_deriver: &XoroshiroSplitter,
        pos: &Vector3<i32>,
        density: f32,
        veins: Option<&VeinSample>,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> Option<&'static BlockState> {
        self.state_sampler.sample(
            &mut self.router,
            ore_random_deriver,
            pos,
            density,
            veins,
            height_estimator,
        )
    }

    #[inline]
    #[must_use]
    pub const fn min_y(&self) -> i8 {
        self.generation_shape.min_y
    }

    #[inline]
    #[must_use]
    pub const fn height(&self) -> u16 {
        self.generation_shape.height
    }

    #[must_use]
    pub fn into_aquifer(self) -> Option<Box<WorldAquiferSampler>> {
        for sampler in self.state_sampler.samplers {
            if let BlockStateSampler::Aquifer(AquiferSampler::Aquifer(aquifer)) = sampler {
                return Some(Box::new(aquifer));
            }
        }
        None
    }
}
