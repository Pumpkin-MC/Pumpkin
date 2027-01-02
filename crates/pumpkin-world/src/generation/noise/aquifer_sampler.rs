use pumpkin_data::{Block, BlockState, noise_settings::NoiseSettings};
use pumpkin_util::{
    math::{clamped_map, floor_div, vector3::Vector3},
    random::{RandomImpl, xoroshiro128::XoroshiroSplitter},
};

use crate::generation::{
    GlobalRandomConfig,
    noise::{
        LAVA_BLOCK, WATER_BLOCK,
        router::{
            chunk_noise_router::ChunkNoiseRouter,
            proto_noise_router::{ProtoNoiseRouter, ProtoNoiseRouters},
            surface_height_sampler::SurfaceHeightEstimateSampler,
        },
    },
    positions::{MIN_HEIGHT_CELL, chunk_pos},
    proto_chunk::StandardChunkFluidLevelSampler,
    section_coords,
};

#[derive(Clone)]
pub struct FluidLevel {
    max_y: i32,
    block: &'static Block,
}

impl FluidLevel {
    #[must_use]
    pub const fn new(max_y: i32, block: &'static Block) -> Self {
        Self { max_y, block }
    }

    #[must_use]
    pub const fn max_y_exclusive(&self) -> i32 {
        self.max_y
    }

    const fn get_block(&self, y: i32) -> &'static Block {
        if y < self.max_y {
            self.block
        } else {
            &Block::AIR
        }
    }
}

pub trait FluidLevelSamplerImpl {
    fn get_fluid_level(&self, x: i32, y: i32, z: i32) -> &FluidLevel;
}

pub enum AquiferSampler {
    SeaLevel(SeaLevelAquiferSampler),
    Aquifer(WorldAquiferSampler),
}

impl AquiferSampler {
    /// Any `block_y > fast_air_above_y` with `density <= 0.0` is guaranteed to sample as `AIR`.
    pub fn fast_air_above_y(&mut self, height_estimator: &mut SurfaceHeightEstimateSampler) -> i32 {
        match self {
            Self::SeaLevel(s) => s.level_sampler.air_above_y(),
            Self::Aquifer(w) => {
                let skip = WorldAquiferSampler::skip_sampling_above_y(
                    &mut w.skip_sampling_above_y,
                    w.surface_level_sample_min_x,
                    w.surface_level_sample_min_z,
                    w.surface_level_sample_max_x,
                    w.surface_level_sample_max_z,
                    height_estimator,
                );
                skip.max(w.fluid_level_sampler.air_above_y())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarverAquiferResult {
    pub state: Option<&'static BlockState>,
    pub should_schedule_fluid_update: bool,
}

pub struct CarverAquiferSampler<'a> {
    aquifer: WorldAquiferSampler,
    base_router: &'a ProtoNoiseRouter,
    router: Option<ChunkNoiseRouter<'a>>,
    height_estimator: Option<SurfaceHeightEstimateSampler<'a>>,
}

impl<'a> CarverAquiferSampler<'a> {
    #[must_use]
    pub fn new(
        chunk_x: i32,
        chunk_z: i32,
        base_router: &'a ProtoNoiseRouters,
        random_config: &GlobalRandomConfig,
        settings: &NoiseSettings,
    ) -> Self {
        let shape = &settings.shape;
        let surface_config =
            super::router::surface_height_sampler::SurfaceHeightSamplerBuilderOptions::new(
                shape.min_y as i32,
                shape.max_y() as i32,
                shape.vertical_cell_block_count() as usize,
            );
        let fluid_level = StandardChunkFluidLevelSampler::new(
            FluidLevel::new(
                settings.sea_level,
                Block::from_state_id(settings.default_fluid.id),
            ),
            FluidLevel::new(-54, &Block::LAVA),
        );

        Self {
            aquifer: WorldAquiferSampler::new(
                chunk_x,
                chunk_z,
                &random_config.aquifer_random_deriver,
                shape.min_y,
                shape.height,
                fluid_level,
            ),
            base_router: &base_router.noise,
            router: None,
            height_estimator: Some(SurfaceHeightEstimateSampler::generate(
                &base_router.surface_estimator,
                &surface_config,
            )),
        }
    }

    #[must_use]
    pub fn new_for_carving(
        chunk_x: i32,
        chunk_z: i32,
        base_router: &'a ProtoNoiseRouters,
        random_config: &GlobalRandomConfig,
        settings: &NoiseSettings,
        existing_aquifer: Option<Box<WorldAquiferSampler>>,
    ) -> Self {
        let shape = &settings.shape;
        let aquifer = existing_aquifer.map_or_else(
            || {
                let fluid_level = StandardChunkFluidLevelSampler::new(
                    FluidLevel::new(
                        settings.sea_level,
                        Block::from_state_id(settings.default_fluid.id),
                    ),
                    FluidLevel::new(-54, &Block::LAVA),
                );
                WorldAquiferSampler::new(
                    chunk_x,
                    chunk_z,
                    &random_config.aquifer_random_deriver,
                    shape.min_y,
                    shape.height,
                    fluid_level,
                )
            },
            |boxed| *boxed,
        );

        Self {
            aquifer,
            base_router: &base_router.noise,
            router: None,
            height_estimator: None,
        }
    }

    pub fn compute(&mut self, pos: &Vector3<i32>, density: f32) -> CarverAquiferResult {
        let Some(height_estimator) = self.height_estimator.as_mut() else {
            return CarverAquiferResult {
                state: None,
                should_schedule_fluid_update: false,
            };
        };
        let router = self
            .router
            .get_or_insert_with(|| ChunkNoiseRouter::generate_aquifer(self.base_router));
        let (state, should_schedule_fluid_update) =
            self.aquifer
                .apply_internal(router, pos, height_estimator, density);

        CarverAquiferResult {
            state,
            should_schedule_fluid_update,
        }
    }

    pub fn compute_with_estimator(
        &mut self,
        pos: &Vector3<i32>,
        density: f32,
        height_estimator: &mut SurfaceHeightEstimateSampler<'a>,
    ) -> CarverAquiferResult {
        let router = self
            .router
            .get_or_insert_with(|| ChunkNoiseRouter::generate_aquifer(self.base_router));
        let (state, should_schedule_fluid_update) =
            self.aquifer
                .apply_internal(router, pos, height_estimator, density);

        CarverAquiferResult {
            state,
            should_schedule_fluid_update,
        }
    }
}

macro_rules! packed_position_index {
    ($local_x:expr,$local_y:expr,$local_z:expr,$dim_y:expr,$dim_z:expr) => {
        ($local_x * $dim_z + $local_z) * $dim_y + $local_y
    };
}

macro_rules! local_xz {
    ($xz:expr) => {
        floor_div($xz, 16)
    };
}

macro_rules! local_y {
    ($y:expr) => {
        floor_div($y, 12)
    };
}

macro_rules! from_grid_xz {
    ($grid:expr, $offset:expr) => {
        ($grid << 4) + $offset
    };
}

macro_rules! from_grid_y {
    ($grid:expr, $offset:expr) => {
        $grid * 12 + $offset
    };
}

#[derive(Clone, Copy, Default)]
struct AquiferPoint {
    x: i32,
    y: i32,
    z: i32,
    index: u32,
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn aquifer_dxz2_avx2(px: &[i32; 12], pz: &[i32; 12], sx: i32, sz: i32) -> [i32; 12] {
    use std::arch::x86_64::{
        _mm_add_epi32, _mm_loadu_si128, _mm_mullo_epi32, _mm_set1_epi32, _mm_storeu_si128,
        _mm_sub_epi32, _mm256_add_epi32, _mm256_loadu_si256, _mm256_mullo_epi32, _mm256_set1_epi32,
        _mm256_storeu_si256, _mm256_sub_epi32,
    };
    let mut out = [0i32; 12];
    let vsx = _mm256_set1_epi32(sx);
    let vsz = _mm256_set1_epi32(sz);
    // SAFETY: `px`, `pz`, and `out` are `[i32; 12]`, so lanes `0..8` (32 bytes)
    // and lanes `8..12` (16 bytes) are strictly in-bounds for unaligned loads/stores.
    unsafe {
        let dx8 = _mm256_sub_epi32(_mm256_loadu_si256(px.as_ptr().cast()), vsx);
        let dz8 = _mm256_sub_epi32(_mm256_loadu_si256(pz.as_ptr().cast()), vsz);
        let d8 = _mm256_add_epi32(_mm256_mullo_epi32(dx8, dx8), _mm256_mullo_epi32(dz8, dz8));
        _mm256_storeu_si256(out.as_mut_ptr().cast(), d8);

        let dx4 = _mm_sub_epi32(
            _mm_loadu_si128(px.as_ptr().add(8).cast()),
            _mm_set1_epi32(sx),
        );
        let dz4 = _mm_sub_epi32(
            _mm_loadu_si128(pz.as_ptr().add(8).cast()),
            _mm_set1_epi32(sz),
        );
        let d4 = _mm_add_epi32(_mm_mullo_epi32(dx4, dx4), _mm_mullo_epi32(dz4, dz4));
        _mm_storeu_si128(out.as_mut_ptr().add(8).cast(), d4);
        out
    }
}

#[inline]
fn aquifer_dxz2(px: &[i32; 12], pz: &[i32; 12], sx: i32, sz: i32) -> [i32; 12] {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 availability verified by `is_x86_feature_detected!`.
        return unsafe { aquifer_dxz2_avx2(px, pz, sx, sz) };
    }
    let mut out = [0i32; 12];
    for i in 0..12 {
        let dx = px[i] - sx;
        let dz = pz[i] - sz;
        out[i] = dx * dx + dz * dz;
    }
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn aquifer_dists_y_avx2(dxz2: &[i32; 12], py: &[i32; 12], sy: i32) -> [i32; 12] {
    use std::arch::x86_64::{
        _mm_add_epi32, _mm_loadu_si128, _mm_mullo_epi32, _mm_set1_epi32, _mm_storeu_si128,
        _mm_sub_epi32, _mm256_add_epi32, _mm256_loadu_si256, _mm256_mullo_epi32, _mm256_set1_epi32,
        _mm256_storeu_si256, _mm256_sub_epi32,
    };
    let mut dists = [0i32; 12];
    let vsy = _mm256_set1_epi32(sy);
    // SAFETY: `dxz2`, `py`, and `dists` are `[i32; 12]`, so lanes `0..8` (32 bytes)
    // and lanes `8..12` (16 bytes) are strictly in-bounds for unaligned loads/stores.
    unsafe {
        let dy8 = _mm256_sub_epi32(_mm256_loadu_si256(py.as_ptr().cast()), vsy);
        let d8 = _mm256_add_epi32(
            _mm256_loadu_si256(dxz2.as_ptr().cast()),
            _mm256_mullo_epi32(dy8, dy8),
        );
        _mm256_storeu_si256(dists.as_mut_ptr().cast(), d8);

        let dy4 = _mm_sub_epi32(
            _mm_loadu_si128(py.as_ptr().add(8).cast()),
            _mm_set1_epi32(sy),
        );
        let d4 = _mm_add_epi32(
            _mm_loadu_si128(dxz2.as_ptr().add(8).cast()),
            _mm_mullo_epi32(dy4, dy4),
        );
        _mm_storeu_si128(dists.as_mut_ptr().add(8).cast(), d4);
        dists
    }
}

#[inline]
fn aquifer_dists_y(dxz2: &[i32; 12], py: &[i32; 12], sy: i32) -> [i32; 12] {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 availability verified by `is_x86_feature_detected!`.
        return unsafe { aquifer_dists_y_avx2(dxz2, py, sy) };
    }
    let mut dists = [0i32; 12];
    for i in 0..12 {
        let dy = py[i] - sy;
        dists[i] = dxz2[i] + dy * dy;
    }
    dists
}

#[derive(Clone, Copy)]
struct CachedCellPoints {
    scaled_x: i32,
    scaled_y: i32,
    scaled_z: i32,
    valid: bool,
    col_x: i32,
    col_z: i32,
    px: [i32; 12],
    py: [i32; 12],
    pz: [i32; 12],
    dxz2: [i32; 12],
    indices: [u32; 12],
}

impl Default for CachedCellPoints {
    fn default() -> Self {
        Self {
            scaled_x: i32::MIN,
            scaled_y: i32::MIN,
            scaled_z: i32::MIN,
            valid: false,
            col_x: i32::MIN,
            col_z: i32::MIN,
            px: [0; 12],
            py: [0; 12],
            pz: [0; 12],
            dxz2: [0; 12],
            indices: [0; 12],
        }
    }
}

#[derive(Clone)]
pub struct WorldAquiferSampler {
    fluid_level_sampler: StandardChunkFluidLevelSampler,
    start_x: i32,
    start_y: i32,
    start_z: i32,
    size_y: usize,
    size_z: usize,
    levels: Box<[Option<FluidLevel>]>,
    packed_positions: Box<[AquiferPoint]>,
    surface_level_sample_min_x: i32,
    surface_level_sample_min_z: i32,
    surface_level_sample_max_x: i32,
    surface_level_sample_max_z: i32,
    skip_sampling_above_y: Option<i32>,
    cached_cell: Box<CachedCellPoints>,
}

impl WorldAquiferSampler {
    const CHUNK_POS_OFFSETS: [(i8, i8); 13] = [
        (0, 0),
        (-2, -1),
        (-1, -1),
        (0, -1),
        (1, -1),
        (-3, 0),
        (-2, 0),
        (-1, 0),
        (1, 0),
        (-2, 1),
        (-1, 1),
        (0, 1),
        (1, 1),
    ];

    #[must_use]
    pub fn new(
        chunk_x: i32,
        chunk_z: i32,
        random_deriver: &XoroshiroSplitter,
        minimum_y: i8,
        height: u16,
        fluid_level: StandardChunkFluidLevelSampler,
    ) -> Self {
        let start_x = local_xz!(chunk_pos::start_block_x(chunk_x)) - 1;
        let end_x = local_xz!(chunk_pos::end_block_x(chunk_x)) + 1;
        let size_x = (end_x - start_x) as usize + 1;

        let start_y = local_y!(minimum_y) - 1;
        let end_y = local_y!(minimum_y as i32 + height as i32) + 1;
        let size_y = (end_y - start_y as i32) as usize + 1;

        let start_z = local_xz!(chunk_pos::start_block_z(chunk_z)) - 1;
        let end_z = local_xz!(chunk_pos::end_block_z(chunk_z)) + 1;
        let size_z = (end_z - start_z) as usize + 1;

        let surface_level_sample_min_x = from_grid_xz!(start_x, 0);
        let surface_level_sample_min_z = from_grid_xz!(start_z, 0);
        let surface_level_sample_max_x = from_grid_xz!(end_x, 9);
        let surface_level_sample_max_z = from_grid_xz!(end_z, 9);

        let cache_size = size_x * size_y * size_z;

        let mut packed_positions = vec![AquiferPoint::default(); cache_size];

        for offset_x in 0..size_x {
            for offset_y in 0..size_y {
                for offset_z in 0..size_z {
                    let x = start_x + offset_x as i32;
                    let y = start_y as i32 + offset_y as i32;
                    let z = start_z + offset_z as i32;

                    let mut random = random_deriver.split_pos(x, y, z);
                    let rand_x = x * 16 + random.next_bounded_i32(10);
                    let rand_y = y * 12 + random.next_bounded_i32(9);
                    let rand_z = z * 16 + random.next_bounded_i32(10);

                    let index =
                        packed_position_index!(offset_x, offset_y, offset_z, size_y, size_z);
                    packed_positions[index] = AquiferPoint {
                        x: rand_x,
                        y: rand_y,
                        z: rand_z,
                        index: index as u32,
                    };
                }
            }
        }

        Self {
            fluid_level_sampler: fluid_level,
            start_x,
            start_y: start_y as i32,
            start_z,
            size_y,
            size_z,
            levels: vec![None; cache_size as usize].into(),
            packed_positions: packed_positions.into(),
            surface_level_sample_min_x,
            surface_level_sample_min_z,
            surface_level_sample_max_x,
            surface_level_sample_max_z,
            skip_sampling_above_y: None,
            cached_cell: Box::default(),
        }
    }

    fn skip_sampling_above_y(
        cache: &mut Option<i32>,
        surface_level_sample_min_x: i32,
        surface_level_sample_min_z: i32,
        surface_level_sample_max_x: i32,
        surface_level_sample_max_z: i32,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> i32 {
        if let Some(y) = *cache {
            return y;
        }

        let mut max_surface_level = i32::MIN;
        let mut z = surface_level_sample_min_z;
        while z <= surface_level_sample_max_z {
            let mut x = surface_level_sample_min_x;
            while x <= surface_level_sample_max_x {
                let level = height_estimator.estimate_height(x, z);
                if level > max_surface_level {
                    max_surface_level = level;
                }
                x += 4;
            }
            z += 4;
        }

        let adjusted_surface_level = max_surface_level + 8;
        let skip_sampling_above_grid_y = local_y!(adjusted_surface_level + 12) + 1;
        let y = from_grid_y!(skip_sampling_above_grid_y, 11) - 1;

        *cache = Some(y);
        y
    }

    fn checked_packed_position_index(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let local_x = usize::try_from(x - self.start_x).ok()?;
        let local_y = usize::try_from(y - self.start_y).ok()?;
        let local_z = usize::try_from(z - self.start_z).ok()?;

        if local_y >= self.size_y || local_z >= self.size_z {
            return None;
        }

        let index = packed_position_index!(local_x, local_y, local_z, self.size_y, self.size_z);
        (index < self.packed_positions.len()).then_some(index)
    }

    fn ensure_cell_points(&mut self, x: i32, y: i32, z: i32) -> bool {
        if self.cached_cell.scaled_x == x
            && self.cached_cell.scaled_y == y
            && self.cached_cell.scaled_z == z
        {
            return self.cached_cell.valid;
        }
        self.cached_cell.scaled_x = x;
        self.cached_cell.scaled_y = y;
        self.cached_cell.scaled_z = z;
        self.cached_cell.col_x = i32::MIN;
        self.cached_cell.col_z = i32::MIN;
        let Some(points) = self.random_positions_for_pos(x, y, z) else {
            self.cached_cell.valid = false;
            return false;
        };
        for (i, pt) in points.into_iter().enumerate() {
            self.cached_cell.px[i] = pt.x;
            self.cached_cell.py[i] = pt.y;
            self.cached_cell.pz[i] = pt.z;
            self.cached_cell.indices[i] = pt.index;
        }
        self.cached_cell.valid = true;
        true
    }

    fn random_positions_for_pos(&self, x: i32, y: i32, z: i32) -> Option<[AquiferPoint; 12]> {
        let sy = self.size_y;
        let syz = self.size_y * self.size_z;

        let i00 = self.checked_packed_position_index(x, y - 1, z)?;
        let i01 = i00 + sy;
        let i10 = i00 + syz;
        let i11 = i10 + sy;

        if i11 + 2 >= self.packed_positions.len() {
            return None;
        }

        let p = &self.packed_positions;

        Some([
            p[i11 + 2],
            p[i10 + 2],
            p[i01 + 2],
            p[i00 + 2],
            p[i11 + 1],
            p[i10 + 1],
            p[i01 + 1],
            p[i00 + 1],
            p[i11],
            p[i10],
            p[i01],
            p[i00],
        ])
    }

    #[inline]
    fn max_distance(i: i32, a: i32) -> f32 {
        1.0 - ((a - i).abs() as f32) / 25.0
    }

    fn calculate_density(
        barrier_sample: &mut Option<f32>,
        pos: &Vector3<i32>,
        router: &mut ChunkNoiseRouter,
        level_1: &FluidLevel,
        level_2: &FluidLevel,
    ) -> f32 {
        let y = pos.y;
        let block_state1 = level_1.get_block(y);
        let block_state2 = level_2.get_block(y);

        if (block_state1 != &LAVA_BLOCK || block_state2 != &WATER_BLOCK)
            && (block_state1 != &WATER_BLOCK || block_state2 != &LAVA_BLOCK)
        {
            let level_diff = (level_1.max_y - level_2.max_y).abs();
            if level_diff == 0 {
                0.0
            } else {
                let avg_level = 0.5 * (level_1.max_y + level_2.max_y) as f32;
                let scaled_level = y as f32 + 0.5 - avg_level;
                let halved_diff = level_diff as f32 / 2.0;

                let o = halved_diff - scaled_level.abs();
                let q = if scaled_level > 0.0 {
                    if o > 0.0 { o / 1.5 } else { o / 2.5 }
                } else {
                    let p = 3.0 + o;
                    if p > 0.0 { p / 3.0 } else { p / 10.0 }
                };

                let r = if (-2.0..=2.0).contains(&q) {
                    *barrier_sample.get_or_insert_with(|| router.barrier_noise(pos))
                } else {
                    0.0
                };

                2.0 * (r + q)
            }
        } else {
            2.0
        }
    }

    fn get_water_level(
        &mut self,
        point: AquiferPoint,
        router: &mut ChunkNoiseRouter,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> FluidLevel {
        let index = point.index as usize;
        if let Some(ref level) = self.levels[index] {
            return level.clone();
        }

        let sampled = Self::get_fluid_level(
            &self.fluid_level_sampler,
            point.x,
            point.y,
            point.z,
            router,
            height_estimator,
        );

        self.levels[index] = Some(sampled.clone());
        sampled
    }

    fn get_fluid_level(
        fluid_level_sampler: &StandardChunkFluidLevelSampler,
        block_x: i32,
        block_y: i32,
        block_z: i32,
        router: &mut ChunkNoiseRouter,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> FluidLevel {
        let fluid_level = fluid_level_sampler.get_fluid_level(block_x, block_y, block_z);
        let j = block_y + 12;
        let k = block_y - 12;
        let mut bl = false;
        let mut min_surface_estimate = i32::MAX;

        for (offset_x, offset_z) in Self::CHUNK_POS_OFFSETS {
            let x = block_x + section_coords::section_to_block(offset_x as i32);
            let z = block_z + section_coords::section_to_block(offset_z as i32);

            let n = height_estimator.estimate_height(x, z);
            let o = n + 8;
            let bl2 = offset_x == 0 && offset_z == 0;

            if bl2 && k > o {
                return fluid_level.clone();
            }

            let bl3 = j > o;
            if bl3 || bl2 {
                let fluid_level = fluid_level_sampler.get_fluid_level(x, o, z);
                if !fluid_level.get_block(o).default_state.is_air() {
                    if bl2 {
                        bl = true;
                    }

                    if bl3 {
                        return fluid_level.clone();
                    }
                }
            }

            min_surface_estimate = min_surface_estimate.min(n);
        }

        let p = Self::get_fluid_block_y(
            block_x,
            block_y,
            block_z,
            fluid_level,
            min_surface_estimate,
            bl,
            router,
        );
        FluidLevel::new(
            p,
            Self::get_fluid_block_state(block_x, block_y, block_z, fluid_level, p, router),
        )
    }

    fn get_fluid_block_y(
        block_x: i32,
        block_y: i32,
        block_z: i32,
        default_level: &FluidLevel,
        surface_height_estimate: i32,
        map_y: bool,
        router: &mut ChunkNoiseRouter,
    ) -> i32 {
        let pos = Vector3::new(block_x, block_y, block_z);

        let is_deep_dark = router.erosion(&pos) < -0.225 && router.depth(&pos) > 0.9;

        let (d, e) = if is_deep_dark {
            (-1.0, -1.0)
        } else {
            let top_y = surface_height_estimate + 8 - block_y;
            let f = if map_y {
                clamped_map(top_y as f32, 0.0, 64.0, 1.0, 0.0)
            } else {
                0.0
            };

            let g = router.fluid_level_floodedness_noise(&pos).clamp(-1.0, 1.0);
            let h = pumpkin_util::math::map(f, 1.0, 0.0, -0.3, 0.8);
            let k = pumpkin_util::math::map(f, 1.0, 0.0, -0.8, 0.4);

            (g - k, g - h)
        };

        if e > 0.0 {
            default_level.max_y
        } else if d > 0.0 {
            Self::get_noise_based_fluid_level(
                block_x,
                block_y,
                block_z,
                surface_height_estimate,
                router,
            )
        } else {
            MIN_HEIGHT_CELL
        }
    }

    fn get_noise_based_fluid_level(
        block_x: i32,
        block_y: i32,
        block_z: i32,
        surface_height_estimate: i32,
        router: &mut ChunkNoiseRouter,
    ) -> i32 {
        let x = floor_div(block_x, 16);
        let y = floor_div(block_y, 40);
        let z = floor_div(block_z, 16);

        let local_y = y * 40 + 20;

        let sample = router.fluid_level_spread_noise(&Vector3::new(x, y, z)) * 10.0;
        let to_nearest_multiple_of_three = (sample / 3.0).floor() as i32 * 3;
        let local_height = to_nearest_multiple_of_three + local_y;

        surface_height_estimate.min(local_height)
    }

    fn get_fluid_block_state(
        block_x: i32,
        block_y: i32,
        block_z: i32,
        default_level: &FluidLevel,
        level: i32,
        router: &mut ChunkNoiseRouter,
    ) -> &'static Block {
        if level <= -10 && level != MIN_HEIGHT_CELL && default_level.block != &LAVA_BLOCK {
            let x = floor_div(block_x, 64);
            let y = floor_div(block_y, 40);
            let z = floor_div(block_z, 64);

            let sample = router.lava_noise(&Vector3::new(x, y, z));

            if sample.abs() > 0.3 {
                return &LAVA_BLOCK;
            }
        }

        default_level.block
    }

    #[expect(clippy::too_many_lines)]
    fn apply_internal(
        &mut self,
        router: &mut ChunkNoiseRouter,
        pos: &Vector3<i32>,
        height_estimator: &mut SurfaceHeightEstimateSampler,
        density: f32,
    ) -> (Option<&'static BlockState>, bool) {
        if density > 0.0 {
            return (None, false);
        }

        let sample_x = pos.x;
        let sample_y = pos.y;
        let sample_z = pos.z;

        let default_block = self
            .fluid_level_sampler
            .get_fluid_level(sample_x, sample_y, sample_z)
            .get_block(sample_y);
        let skip_sampling_above_y = Self::skip_sampling_above_y(
            &mut self.skip_sampling_above_y,
            self.surface_level_sample_min_x,
            self.surface_level_sample_min_z,
            self.surface_level_sample_max_x,
            self.surface_level_sample_max_z,
            height_estimator,
        );

        if sample_y > skip_sampling_above_y {
            return (Some(default_block.default_state), false);
        }

        if default_block == &LAVA_BLOCK {
            return (Some(LAVA_BLOCK.default_state), false);
        }

        let scaled_x = local_xz!(sample_x - 5);
        let scaled_y = local_y!(sample_y + 1);
        let scaled_z = local_xz!(sample_z - 5);

        if !self.ensure_cell_points(scaled_x, scaled_y, scaled_z) {
            return (Some(default_block.default_state), false);
        }

        if self.cached_cell.col_x != sample_x || self.cached_cell.col_z != sample_z {
            self.cached_cell.col_x = sample_x;
            self.cached_cell.col_z = sample_z;
            self.cached_cell.dxz2 = aquifer_dxz2(
                &self.cached_cell.px,
                &self.cached_cell.pz,
                sample_x,
                sample_z,
            );
        }
        let dists = aquifer_dists_y(&self.cached_cell.dxz2, &self.cached_cell.py, sample_y);

        // Pack `(dist << 4) | slot_idx` so every key is unique and `<` breaks ties by
        // smaller `slot_idx` (matching the original insertion sort) without branches.
        let mut k0 = u64::MAX;
        let mut k1 = u64::MAX;
        for (slot_idx, &h) in dists.iter().enumerate() {
            let key = (u64::from(h as u32) << 4) | (slot_idx as u64);
            let next0 = k0.min(key);
            let rem = k0.max(key);
            k0 = next0;
            k1 = k1.min(rem);
        }
        let slot0 = (k0 & 0xF) as usize;
        let dist0 = (k0 >> 4) as i32;
        let slot1 = (k1 & 0xF) as usize;
        let dist1 = (k1 >> 4) as i32;

        let point_at = |cell: &CachedCellPoints, slot: usize| AquiferPoint {
            x: cell.px[slot],
            y: cell.py[slot],
            z: cell.pz[slot],
            index: cell.indices[slot],
        };
        let p0 = point_at(&self.cached_cell, slot0);
        let p1 = point_at(&self.cached_cell, slot1);

        let fluid_level2 = self.get_water_level(p0, router, height_estimator);
        let block_state = fluid_level2.get_block(sample_y);
        let sim12 = Self::max_distance(dist0, dist1);

        if sim12 <= 0.0 {
            let should_schedule = if sim12 >= -0.12 {
                // FLOWING_UPDATE_SIMILARITY
                let fluid_level3 = self.get_water_level(p1, router, height_estimator);
                fluid_level2.block != fluid_level3.block || fluid_level2.max_y != fluid_level3.max_y
            } else {
                false
            };
            return (Some(block_state.default_state), should_schedule);
        }

        if block_state == &WATER_BLOCK
            && self
                .fluid_level_sampler
                .get_fluid_level(sample_x, sample_y - 1, sample_z)
                .get_block(sample_y - 1)
                == &LAVA_BLOCK
        {
            return (Some(block_state.default_state), true);
        }

        let mut barrier_sample = None;
        let fluid_level3 = self.get_water_level(p1, router, height_estimator);
        let barrier12 = sim12
            * Self::calculate_density(
                &mut barrier_sample,
                pos,
                router,
                &fluid_level2,
                &fluid_level3,
            );

        if density + barrier12 > 0.0 {
            return (None, false);
        }

        // Only locate the 3rd nearest point once the first two points are close enough
        // to require barrier/flow checks.
        let mut k2 = u64::MAX;
        for (slot_idx, &h) in dists.iter().enumerate() {
            let key = (u64::from(h as u32) << 4) | (slot_idx as u64);
            if key > k1 {
                k2 = k2.min(key);
            }
        }
        let slot2 = (k2 & 0xF) as usize;
        let dist2 = (k2 >> 4) as i32;
        let p2 = point_at(&self.cached_cell, slot2);

        let fluid_level4 = self.get_water_level(p2, router, height_estimator);
        let sim13 = Self::max_distance(dist0, dist2);
        if sim13 > 0.0 {
            let barrier13 = sim12
                * sim13
                * Self::calculate_density(
                    &mut barrier_sample,
                    pos,
                    router,
                    &fluid_level2,
                    &fluid_level4,
                );
            if density + barrier13 > 0.0 {
                return (None, false);
            }
        }

        let sim23 = Self::max_distance(dist1, dist2);
        if sim23 > 0.0 {
            let barrier23 = sim12
                * sim23
                * Self::calculate_density(
                    &mut barrier_sample,
                    pos,
                    router,
                    &fluid_level3,
                    &fluid_level4,
                );
            if density + barrier23 > 0.0 {
                return (None, false);
            }
        }

        let may_flow12 =
            fluid_level2.block != fluid_level3.block || fluid_level2.max_y != fluid_level3.max_y;
        let may_flow23 = sim23 >= -0.12
            && (fluid_level3.block != fluid_level4.block
                || fluid_level3.max_y != fluid_level4.max_y);
        let may_flow13 = sim13 >= -0.12
            && (fluid_level2.block != fluid_level4.block
                || fluid_level2.max_y != fluid_level4.max_y);

        let should_schedule = if may_flow12 || may_flow23 || may_flow13 {
            true
        } else if sim13 >= -0.12 {
            let mut k3 = u64::MAX;
            for (slot_idx, &h) in dists.iter().enumerate() {
                let key = (u64::from(h as u32) << 4) | (slot_idx as u64);
                if key > k2 {
                    k3 = k3.min(key);
                }
            }
            let slot3 = (k3 & 0xF) as usize;
            let dist3 = (k3 >> 4) as i32;
            Self::max_distance(dist0, dist3) >= -0.12 && {
                let p3 = point_at(&self.cached_cell, slot3);
                let fluid_level5 = self.get_water_level(p3, router, height_estimator);
                fluid_level2.block != fluid_level5.block || fluid_level2.max_y != fluid_level5.max_y
            }
        } else {
            false
        };

        (Some(block_state.default_state), should_schedule)
    }
}

impl AquiferSamplerImpl for WorldAquiferSampler {
    #[inline]
    fn apply(
        &mut self,
        router: &mut ChunkNoiseRouter,
        pos: &Vector3<i32>,
        density: f32,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> (Option<&'static BlockState>, bool) {
        self.apply_internal(router, pos, height_estimator, density)
    }
}

pub struct SeaLevelAquiferSampler {
    level_sampler: StandardChunkFluidLevelSampler,
}

impl SeaLevelAquiferSampler {
    #[must_use]
    pub const fn new(level_sampler: StandardChunkFluidLevelSampler) -> Self {
        Self { level_sampler }
    }
}

impl AquiferSamplerImpl for SeaLevelAquiferSampler {
    fn apply(
        &mut self,
        _router: &mut ChunkNoiseRouter,
        pos: &Vector3<i32>,
        density: f32,
        _height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> (Option<&'static BlockState>, bool) {
        if density > 0.0 {
            (None, false)
        } else {
            (
                Some(
                    self.level_sampler
                        .get_fluid_level(pos.x, pos.y, pos.z)
                        .get_block(pos.y)
                        .default_state,
                ),
                false,
            )
        }
    }
}

pub trait AquiferSamplerImpl {
    fn apply(
        &mut self,
        router: &mut ChunkNoiseRouter,
        pos: &Vector3<i32>,
        density: f32,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> (Option<&'static BlockState>, bool);
}

impl AquiferSamplerImpl for AquiferSampler {
    #[inline]
    fn apply(
        &mut self,
        router: &mut ChunkNoiseRouter,
        pos: &Vector3<i32>,
        density: f32,
        height_estimator: &mut SurfaceHeightEstimateSampler,
    ) -> (Option<&'static BlockState>, bool) {
        match self {
            Self::SeaLevel(s) => s.apply(router, pos, density, height_estimator),
            Self::Aquifer(a) => a.apply(router, pos, density, height_estimator),
        }
    }
}

#[cfg(test)]
#[allow(clippy::excessive_precision)]
mod random_positions_and_hypot {
    use std::sync::LazyLock;

    use pumpkin_data::{
        BlockStateId, dimension::Dimension, noise_router::OVERWORLD_BASE_NOISE_ROUTER,
        noise_settings::NoiseSettings,
    };
    use pumpkin_util::math::vector3::Vector3;

    use crate::generation::{
        GlobalRandomConfig,
        noise::{
            BlockStateSampler, ChunkNoiseGenerator, LAVA_BLOCK, WATER_BLOCK,
            router::{
                chunk_noise_router::ChunkNoiseRouter,
                density_volume::DensityVolume,
                proto_noise_router::ProtoNoiseRouters,
                surface_height_sampler::{
                    SurfaceHeightEstimateSampler, SurfaceHeightSamplerBuilderOptions,
                },
            },
        },
        positions::chunk_pos,
        proto_chunk::StandardChunkFluidLevelSampler,
    };

    use super::{AquiferSampler, CarverAquiferSampler, FluidLevel, WorldAquiferSampler};

    const SEED: u64 = 0;
    static RANDOM_CONFIG: LazyLock<GlobalRandomConfig> =
        LazyLock::new(|| GlobalRandomConfig::new(SEED, false));
    static PROTO_ROUTER: LazyLock<ProtoNoiseRouters> = LazyLock::new(|| {
        let router_ast = &OVERWORLD_BASE_NOISE_ROUTER;
        ProtoNoiseRouters::generate(router_ast, &RANDOM_CONFIG)
    });

    #[expect(clippy::unreachable)]
    fn create_aquifer(
        base_router: &'_ ProtoNoiseRouters,
    ) -> (
        WorldAquiferSampler,
        ChunkNoiseRouter<'_>,
        SurfaceHeightEstimateSampler<'_>,
    ) {
        const CHUNK_WIDTH: usize = 16;

        let surface_config = NoiseSettings::from_dimension(&Dimension::OVERWORLD);
        let shape = &surface_config.shape;
        let chunk_x = 7;
        let chunk_z = 4;

        let sampler = StandardChunkFluidLevelSampler::new(
            FluidLevel::new(63, &WATER_BLOCK),
            FluidLevel::new(-54, &LAVA_BLOCK),
        );
        let noise = ChunkNoiseGenerator::new(
            &base_router.noise,
            &RANDOM_CONFIG,
            DensityVolume::with_block_step(
                CHUNK_WIDTH,
                shape.height as usize,
                CHUNK_WIDTH,
                chunk_pos::start_block_x(chunk_x),
                i32::from(shape.min_y),
                chunk_pos::start_block_z(chunk_z),
            ),
            shape,
            sampler,
            true,
            true,
            Vec::new(),
            Vec::new(),
            None,
        );
        let mut samplers_vec = noise.state_sampler.samplers.into_vec();
        let first_sampler = samplers_vec.remove(0);

        let BlockStateSampler::Aquifer(sampler) = first_sampler else {
            panic!("Expected Aquifer")
        };

        let AquiferSampler::Aquifer(aquifer) = sampler else {
            unreachable!()
        };

        let surface_height_estimator_options = SurfaceHeightSamplerBuilderOptions::new(
            shape.min_y as i32,
            shape.max_y() as i32,
            shape.vertical_cell_block_count() as usize,
        );
        let height_estimator = SurfaceHeightEstimateSampler::generate(
            &base_router.surface_estimator,
            &surface_height_estimator_options,
        );

        (aquifer, noise.router, height_estimator)
    }

    fn create_carver_aquifer() -> CarverAquiferSampler<'static> {
        let settings = NoiseSettings::from_dimension(&Dimension::OVERWORLD);
        CarverAquiferSampler::new(7, 4, &PROTO_ROUTER, &RANDOM_CONFIG, settings)
    }

    #[test]
    fn carver_aquifer_returns_stable_output() {
        let pos = Vector3::new(112, 0, 64);
        let mut first = create_carver_aquifer();
        let mut second = create_carver_aquifer();

        assert_eq!(first.compute(&pos, -1.0), second.compute(&pos, -1.0));
    }

    #[test]
    fn carver_aquifer_handles_chunk_edges() {
        let mut aquifer = create_carver_aquifer();
        let positions = [
            Vector3::new(112, -64, 64),
            Vector3::new(127, -64, 79),
            Vector3::new(112, 319, 79),
            Vector3::new(127, 319, 64),
        ];

        for pos in positions {
            let _ = aquifer.compute(&pos, -1.0);
        }
    }

    #[test]
    fn carver_aquifer_reports_fluid_schedule_signal() {
        let mut aquifer = create_carver_aquifer();
        let mut found_schedule = false;

        'positions: for y in -64..=63 {
            for x in 112..=127 {
                for z in 64..=79 {
                    if aquifer
                        .compute(&Vector3::new(x, y, z), -1.0)
                        .should_schedule_fluid_update
                    {
                        found_schedule = true;
                        break 'positions;
                    }
                }
            }
        }

        assert!(found_schedule);
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn get_fluid_block_state() {
        let (_, mut router, _) = create_aquifer(&PROTO_ROUTER);
        let level = FluidLevel::new(0, &WATER_BLOCK);

        let values = [
            ((-100, -100, -100), &WATER_BLOCK),
            ((-100, -100, -50), &LAVA_BLOCK),
            ((-100, -100, 0), &WATER_BLOCK),
            ((-100, -100, 50), &WATER_BLOCK),
            ((-100, -100, 100), &WATER_BLOCK),
            ((-100, -50, -100), &WATER_BLOCK),
            ((-100, -50, -50), &LAVA_BLOCK),
            ((-100, -50, 0), &LAVA_BLOCK),
            ((-100, -50, 50), &LAVA_BLOCK),
            ((-100, -50, 100), &WATER_BLOCK),
            ((-100, 0, -100), &WATER_BLOCK),
            ((-100, 0, -50), &WATER_BLOCK),
            ((-100, 0, 0), &WATER_BLOCK),
            ((-100, 0, 50), &WATER_BLOCK),
            ((-100, 0, 100), &WATER_BLOCK),
            ((-100, 50, -100), &WATER_BLOCK),
            ((-100, 50, -50), &WATER_BLOCK),
            ((-100, 50, 0), &WATER_BLOCK),
            ((-100, 50, 50), &WATER_BLOCK),
            ((-100, 50, 100), &WATER_BLOCK),
            ((-100, 100, -100), &WATER_BLOCK),
            ((-100, 100, -50), &WATER_BLOCK),
            ((-100, 100, 0), &WATER_BLOCK),
            ((-100, 100, 50), &WATER_BLOCK),
            ((-100, 100, 100), &WATER_BLOCK),
            ((-50, -100, -100), &WATER_BLOCK),
            ((-50, -100, -50), &WATER_BLOCK),
            ((-50, -100, 0), &LAVA_BLOCK),
            ((-50, -100, 50), &LAVA_BLOCK),
            ((-50, -100, 100), &WATER_BLOCK),
            ((-50, -50, -100), &WATER_BLOCK),
            ((-50, -50, -50), &WATER_BLOCK),
            ((-50, -50, 0), &WATER_BLOCK),
            ((-50, -50, 50), &WATER_BLOCK),
            ((-50, -50, 100), &WATER_BLOCK),
            ((-50, 0, -100), &LAVA_BLOCK),
            ((-50, 0, -50), &WATER_BLOCK),
            ((-50, 0, 0), &WATER_BLOCK),
            ((-50, 0, 50), &WATER_BLOCK),
            ((-50, 0, 100), &WATER_BLOCK),
            ((-50, 50, -100), &WATER_BLOCK),
            ((-50, 50, -50), &WATER_BLOCK),
            ((-50, 50, 0), &LAVA_BLOCK),
            ((-50, 50, 50), &LAVA_BLOCK),
            ((-50, 50, 100), &WATER_BLOCK),
            ((-50, 100, -100), &WATER_BLOCK),
            ((-50, 100, -50), &WATER_BLOCK),
            ((-50, 100, 0), &LAVA_BLOCK),
            ((-50, 100, 50), &LAVA_BLOCK),
            ((-50, 100, 100), &LAVA_BLOCK),
            ((0, -100, -100), &WATER_BLOCK),
            ((0, -100, -50), &LAVA_BLOCK),
            ((0, -100, 0), &LAVA_BLOCK),
            ((0, -100, 50), &LAVA_BLOCK),
            ((0, -100, 100), &WATER_BLOCK),
            ((0, -50, -100), &WATER_BLOCK),
            ((0, -50, -50), &WATER_BLOCK),
            ((0, -50, 0), &WATER_BLOCK),
            ((0, -50, 50), &WATER_BLOCK),
            ((0, -50, 100), &WATER_BLOCK),
            ((0, 0, -100), &LAVA_BLOCK),
            ((0, 0, -50), &LAVA_BLOCK),
            ((0, 0, 0), &WATER_BLOCK),
            ((0, 0, 50), &WATER_BLOCK),
            ((0, 0, 100), &WATER_BLOCK),
            ((0, 50, -100), &WATER_BLOCK),
            ((0, 50, -50), &WATER_BLOCK),
            ((0, 50, 0), &WATER_BLOCK),
            ((0, 50, 50), &WATER_BLOCK),
            ((0, 50, 100), &WATER_BLOCK),
            ((0, 100, -100), &WATER_BLOCK),
            ((0, 100, -50), &LAVA_BLOCK),
            ((0, 100, 0), &WATER_BLOCK),
            ((0, 100, 50), &WATER_BLOCK),
            ((0, 100, 100), &WATER_BLOCK),
            ((50, -100, -100), &WATER_BLOCK),
            ((50, -100, -50), &LAVA_BLOCK),
            ((50, -100, 0), &LAVA_BLOCK),
            ((50, -100, 50), &LAVA_BLOCK),
            ((50, -100, 100), &WATER_BLOCK),
            ((50, -50, -100), &WATER_BLOCK),
            ((50, -50, -50), &WATER_BLOCK),
            ((50, -50, 0), &WATER_BLOCK),
            ((50, -50, 50), &WATER_BLOCK),
            ((50, -50, 100), &WATER_BLOCK),
            ((50, 0, -100), &LAVA_BLOCK),
            ((50, 0, -50), &LAVA_BLOCK),
            ((50, 0, 0), &WATER_BLOCK),
            ((50, 0, 50), &WATER_BLOCK),
            ((50, 0, 100), &WATER_BLOCK),
            ((50, 50, -100), &WATER_BLOCK),
            ((50, 50, -50), &WATER_BLOCK),
            ((50, 50, 0), &WATER_BLOCK),
            ((50, 50, 50), &WATER_BLOCK),
            ((50, 50, 100), &WATER_BLOCK),
            ((50, 100, -100), &WATER_BLOCK),
            ((50, 100, -50), &LAVA_BLOCK),
            ((50, 100, 0), &WATER_BLOCK),
            ((50, 100, 50), &WATER_BLOCK),
            ((50, 100, 100), &WATER_BLOCK),
            ((100, -100, -100), &WATER_BLOCK),
            ((100, -100, -50), &LAVA_BLOCK),
            ((100, -100, 0), &WATER_BLOCK),
            ((100, -100, 50), &WATER_BLOCK),
            ((100, -100, 100), &WATER_BLOCK),
            ((100, -50, -100), &LAVA_BLOCK),
            ((100, -50, -50), &LAVA_BLOCK),
            ((100, -50, 0), &LAVA_BLOCK),
            ((100, -50, 50), &LAVA_BLOCK),
            ((100, -50, 100), &LAVA_BLOCK),
            ((100, 0, -100), &WATER_BLOCK),
            ((100, 0, -50), &LAVA_BLOCK),
            ((100, 0, 0), &WATER_BLOCK),
            ((100, 0, 50), &WATER_BLOCK),
            ((100, 0, 100), &LAVA_BLOCK),
            ((100, 50, -100), &WATER_BLOCK),
            ((100, 50, -50), &WATER_BLOCK),
            ((100, 50, 0), &WATER_BLOCK),
            ((100, 50, 50), &WATER_BLOCK),
            ((100, 50, 100), &WATER_BLOCK),
            ((100, 100, -100), &LAVA_BLOCK),
            ((100, 100, -50), &LAVA_BLOCK),
            ((100, 100, 0), &WATER_BLOCK),
            ((100, 100, 50), &WATER_BLOCK),
            ((100, 100, 100), &WATER_BLOCK),
        ];

        for ((x, y, z), result) in values {
            assert_eq!(
                WorldAquiferSampler::get_fluid_block_state(x, y, z, &level, -10, &mut router),
                result
            );
        }
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn get_noise_based_fluid_level() {
        let (_, mut router, _) = create_aquifer(&PROTO_ROUTER);

        let values = [
            ((-100, -100, -100), -103),
            ((-100, -100, -50), -103),
            ((-100, -100, 0), -103),
            ((-100, -100, 50), -103),
            ((-100, -100, 100), -103),
            ((-100, -50, -100), -63),
            ((-100, -50, -50), -63),
            ((-100, -50, 0), -63),
            ((-100, -50, 50), -63),
            ((-100, -50, 100), -63),
            ((-100, 0, -100), 17),
            ((-100, 0, -50), 17),
            ((-100, 0, 0), 17),
            ((-100, 0, 50), 17),
            ((-100, 0, 100), 17),
            ((-100, 50, -100), 57),
            ((-100, 50, -50), 57),
            ((-100, 50, 0), 57),
            ((-100, 50, 50), 57),
            ((-100, 50, 100), 57),
            ((-100, 100, -100), 97),
            ((-100, 100, -50), 97),
            ((-100, 100, 0), 97),
            ((-100, 100, 50), 97),
            ((-100, 100, 100), 97),
            ((-50, -100, -100), -103),
            ((-50, -100, -50), -103),
            ((-50, -100, 0), -103),
            ((-50, -100, 50), -103),
            ((-50, -100, 100), -100),
            ((-50, -50, -100), -63),
            ((-50, -50, -50), -63),
            ((-50, -50, 0), -63),
            ((-50, -50, 50), -63),
            ((-50, -50, 100), -60),
            ((-50, 0, -100), 17),
            ((-50, 0, -50), 17),
            ((-50, 0, 0), 17),
            ((-50, 0, 50), 17),
            ((-50, 0, 100), 20),
            ((-50, 50, -100), 57),
            ((-50, 50, -50), 57),
            ((-50, 50, 0), 57),
            ((-50, 50, 50), 57),
            ((-50, 50, 100), 60),
            ((-50, 100, -100), 97),
            ((-50, 100, -50), 97),
            ((-50, 100, 0), 97),
            ((-50, 100, 50), 97),
            ((-50, 100, 100), 100),
            ((0, -100, -100), -103),
            ((0, -100, -50), -103),
            ((0, -100, 0), -103),
            ((0, -100, 50), -100),
            ((0, -100, 100), -100),
            ((0, -50, -100), -63),
            ((0, -50, -50), -63),
            ((0, -50, 0), -63),
            ((0, -50, 50), -60),
            ((0, -50, 100), -60),
            ((0, 0, -100), 17),
            ((0, 0, -50), 17),
            ((0, 0, 0), 17),
            ((0, 0, 50), 20),
            ((0, 0, 100), 20),
            ((0, 50, -100), 57),
            ((0, 50, -50), 57),
            ((0, 50, 0), 57),
            ((0, 50, 50), 60),
            ((0, 50, 100), 60),
            ((0, 100, -100), 97),
            ((0, 100, -50), 97),
            ((0, 100, 0), 97),
            ((0, 100, 50), 100),
            ((0, 100, 100), 100),
            ((50, -100, -100), -103),
            ((50, -100, -50), -103),
            ((50, -100, 0), -103),
            ((50, -100, 50), -100),
            ((50, -100, 100), -100),
            ((50, -50, -100), -63),
            ((50, -50, -50), -63),
            ((50, -50, 0), -63),
            ((50, -50, 50), -60),
            ((50, -50, 100), -60),
            ((50, 0, -100), 17),
            ((50, 0, -50), 17),
            ((50, 0, 0), 17),
            ((50, 0, 50), 20),
            ((50, 0, 100), 20),
            ((50, 50, -100), 57),
            ((50, 50, -50), 57),
            ((50, 50, 0), 57),
            ((50, 50, 50), 60),
            ((50, 50, 100), 60),
            ((50, 100, -100), 97),
            ((50, 100, -50), 97),
            ((50, 100, 0), 97),
            ((50, 100, 50), 100),
            ((50, 100, 100), 100),
            ((100, -100, -100), -103),
            ((100, -100, -50), -103),
            ((100, -100, 0), -103),
            ((100, -100, 50), -103),
            ((100, -100, 100), -100),
            ((100, -50, -100), -63),
            ((100, -50, -50), -63),
            ((100, -50, 0), -63),
            ((100, -50, 50), -63),
            ((100, -50, 100), -60),
            ((100, 0, -100), 17),
            ((100, 0, -50), 17),
            ((100, 0, 0), 17),
            ((100, 0, 50), 17),
            ((100, 0, 100), 20),
            ((100, 50, -100), 57),
            ((100, 50, -50), 57),
            ((100, 50, 0), 57),
            ((100, 50, 50), 57),
            ((100, 50, 100), 60),
            ((100, 100, -100), 97),
            ((100, 100, -50), 97),
            ((100, 100, 0), 97),
            ((100, 100, 50), 97),
            ((100, 100, 100), 100),
        ];

        for ((x, y, z), result) in values {
            assert_eq!(
                WorldAquiferSampler::get_noise_based_fluid_level(x, y, z, 200, &mut router),
                result
            );
        }
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn get_fluid_block_y() {
        let (_, mut router, _) = create_aquifer(&PROTO_ROUTER);
        let level = FluidLevel::new(0, &WATER_BLOCK);
        let values = [
            ((-100, -100, -100), -32512),
            ((-100, -100, -50), -32512),
            ((-100, -100, 0), -32512),
            ((-100, -100, 50), -32512),
            ((-100, -100, 100), -32512),
            ((-100, -50, -100), -32512),
            ((-100, -50, -50), -63),
            ((-100, -50, 0), -63),
            ((-100, -50, 50), -63),
            ((-100, -50, 100), -32512),
            ((-100, 0, -100), -32512),
            ((-100, 0, -50), -32512),
            ((-100, 0, 0), -32512),
            ((-100, 0, 50), -32512),
            ((-100, 0, 100), -32512),
            ((-100, 50, -100), 57),
            ((-100, 50, -50), 57),
            ((-100, 50, 0), 57),
            ((-100, 50, 50), 57),
            ((-100, 50, 100), 57),
            ((-100, 100, -100), 80),
            ((-100, 100, -50), 0),
            ((-100, 100, 0), 0),
            ((-100, 100, 50), 0),
            ((-100, 100, 100), 0),
            ((-50, -100, -100), -32512),
            ((-50, -100, -50), -32512),
            ((-50, -100, 0), -32512),
            ((-50, -100, 50), -32512),
            ((-50, -100, 100), -32512),
            ((-50, -50, -100), -32512),
            ((-50, -50, -50), -32512),
            ((-50, -50, 0), -32512),
            ((-50, -50, 50), -32512),
            ((-50, -50, 100), -32512),
            ((-50, 0, -100), -32512),
            ((-50, 0, -50), -32512),
            ((-50, 0, 0), -32512),
            ((-50, 0, 50), -32512),
            ((-50, 0, 100), -32512),
            ((-50, 50, -100), -32512),
            ((-50, 50, -50), -32512),
            ((-50, 50, 0), 57),
            ((-50, 50, 50), 57),
            ((-50, 50, 100), 60),
            ((-50, 100, -100), 80),
            ((-50, 100, -50), 0),
            ((-50, 100, 0), 0),
            ((-50, 100, 50), 0),
            ((-50, 100, 100), 0),
            ((0, -100, -100), -32512),
            ((0, -100, -50), -32512),
            ((0, -100, 0), -32512),
            ((0, -100, 50), -32512),
            ((0, -100, 100), -32512),
            ((0, -50, -100), -32512),
            ((0, -50, -50), -32512),
            ((0, -50, 0), -32512),
            ((0, -50, 50), -32512),
            ((0, -50, 100), -32512),
            ((0, 0, -100), -32512),
            ((0, 0, -50), -32512),
            ((0, 0, 0), -32512),
            ((0, 0, 50), -32512),
            ((0, 0, 100), -32512),
            ((0, 50, -100), -32512),
            ((0, 50, -50), -32512),
            ((0, 50, 0), 57),
            ((0, 50, 50), 60),
            ((0, 50, 100), 60),
            ((0, 100, -100), 0),
            ((0, 100, -50), 0),
            ((0, 100, 0), 0),
            ((0, 100, 50), 0),
            ((0, 100, 100), 0),
            ((50, -100, -100), -32512),
            ((50, -100, -50), -32512),
            ((50, -100, 0), -32512),
            ((50, -100, 50), -32512),
            ((50, -100, 100), -100),
            ((50, -50, -100), -32512),
            ((50, -50, -50), -32512),
            ((50, -50, 0), -32512),
            ((50, -50, 50), -32512),
            ((50, -50, 100), -60),
            ((50, 0, -100), -32512),
            ((50, 0, -50), -32512),
            ((50, 0, 0), -32512),
            ((50, 0, 50), -32512),
            ((50, 0, 100), -32512),
            ((50, 50, -100), -32512),
            ((50, 50, -50), -32512),
            ((50, 50, 0), 57),
            ((50, 50, 50), 60),
            ((50, 50, 100), 60),
            ((50, 100, -100), 0),
            ((50, 100, -50), 0),
            ((50, 100, 0), 0),
            ((50, 100, 50), 0),
            ((50, 100, 100), 0),
            ((100, -100, -100), -32512),
            ((100, -100, -50), -32512),
            ((100, -100, 0), -32512),
            ((100, -100, 50), -103),
            ((100, -100, 100), -100),
            ((100, -50, -100), -32512),
            ((100, -50, -50), -32512),
            ((100, -50, 0), -32512),
            ((100, -50, 50), -32512),
            ((100, -50, 100), -60),
            ((100, 0, -100), -32512),
            ((100, 0, -50), -32512),
            ((100, 0, 0), -32512),
            ((100, 0, 50), -32512),
            ((100, 0, 100), -32512),
            ((100, 50, -100), -32512),
            ((100, 50, -50), -32512),
            ((100, 50, 0), 57),
            ((100, 50, 50), 57),
            ((100, 50, 100), 60),
            ((100, 100, -100), 0),
            ((100, 100, -50), 0),
            ((100, 100, 0), 0),
            ((100, 100, 50), 0),
            ((100, 100, 100), 0),
        ];

        for ((x, y, z), result) in values {
            assert_eq!(
                WorldAquiferSampler::get_fluid_block_y(x, y, z, &level, 80, true, &mut router,),
                result
            );
        }

        let values = [
            ((-100, -100, -100), -32512),
            ((-100, -100, -50), -32512),
            ((-100, -100, 0), -32512),
            ((-100, -100, 50), -32512),
            ((-100, -100, 100), -32512),
            ((-100, -50, -100), -32512),
            ((-100, -50, -50), -63),
            ((-100, -50, 0), -63),
            ((-100, -50, 50), -63),
            ((-100, -50, 100), -32512),
            ((-100, 0, -100), -32512),
            ((-100, 0, -50), -32512),
            ((-100, 0, 0), -32512),
            ((-100, 0, 50), -32512),
            ((-100, 0, 100), -32512),
            ((-100, 50, -100), -32512),
            ((-100, 50, -50), -32512),
            ((-100, 50, 0), -32512),
            ((-100, 50, 50), -32512),
            ((-100, 50, 100), -32512),
            ((-100, 100, -100), -32512),
            ((-100, 100, -50), -32512),
            ((-100, 100, 0), -32512),
            ((-100, 100, 50), -32512),
            ((-100, 100, 100), -32512),
            ((-50, -100, -100), -32512),
            ((-50, -100, -50), -32512),
            ((-50, -100, 0), -32512),
            ((-50, -100, 50), -32512),
            ((-50, -100, 100), -32512),
            ((-50, -50, -100), -32512),
            ((-50, -50, -50), -32512),
            ((-50, -50, 0), -32512),
            ((-50, -50, 50), -32512),
            ((-50, -50, 100), -32512),
            ((-50, 0, -100), -32512),
            ((-50, 0, -50), -32512),
            ((-50, 0, 0), -32512),
            ((-50, 0, 50), -32512),
            ((-50, 0, 100), -32512),
            ((-50, 50, -100), -32512),
            ((-50, 50, -50), -32512),
            ((-50, 50, 0), -32512),
            ((-50, 50, 50), -32512),
            ((-50, 50, 100), -32512),
            ((-50, 100, -100), -32512),
            ((-50, 100, -50), -32512),
            ((-50, 100, 0), 80),
            ((-50, 100, 50), -32512),
            ((-50, 100, 100), -32512),
            ((0, -100, -100), -32512),
            ((0, -100, -50), -32512),
            ((0, -100, 0), -32512),
            ((0, -100, 50), -32512),
            ((0, -100, 100), -32512),
            ((0, -50, -100), -32512),
            ((0, -50, -50), -32512),
            ((0, -50, 0), -32512),
            ((0, -50, 50), -32512),
            ((0, -50, 100), -32512),
            ((0, 0, -100), -32512),
            ((0, 0, -50), -32512),
            ((0, 0, 0), -32512),
            ((0, 0, 50), -32512),
            ((0, 0, 100), -32512),
            ((0, 50, -100), -32512),
            ((0, 50, -50), -32512),
            ((0, 50, 0), -32512),
            ((0, 50, 50), -32512),
            ((0, 50, 100), -32512),
            ((0, 100, -100), -32512),
            ((0, 100, -50), -32512),
            ((0, 100, 0), 80),
            ((0, 100, 50), -32512),
            ((0, 100, 100), -32512),
            ((50, -100, -100), -32512),
            ((50, -100, -50), -32512),
            ((50, -100, 0), -32512),
            ((50, -100, 50), -32512),
            ((50, -100, 100), -100),
            ((50, -50, -100), -32512),
            ((50, -50, -50), -32512),
            ((50, -50, 0), -32512),
            ((50, -50, 50), -32512),
            ((50, -50, 100), -60),
            ((50, 0, -100), -32512),
            ((50, 0, -50), -32512),
            ((50, 0, 0), -32512),
            ((50, 0, 50), -32512),
            ((50, 0, 100), -32512),
            ((50, 50, -100), -32512),
            ((50, 50, -50), -32512),
            ((50, 50, 0), -32512),
            ((50, 50, 50), -32512),
            ((50, 50, 100), -32512),
            ((50, 100, -100), -32512),
            ((50, 100, -50), -32512),
            ((50, 100, 0), 80),
            ((50, 100, 50), -32512),
            ((50, 100, 100), -32512),
            ((100, -100, -100), -32512),
            ((100, -100, -50), -32512),
            ((100, -100, 0), -32512),
            ((100, -100, 50), -103),
            ((100, -100, 100), -100),
            ((100, -50, -100), -32512),
            ((100, -50, -50), -32512),
            ((100, -50, 0), -32512),
            ((100, -50, 50), -32512),
            ((100, -50, 100), -60),
            ((100, 0, -100), -32512),
            ((100, 0, -50), -32512),
            ((100, 0, 0), -32512),
            ((100, 0, 50), -32512),
            ((100, 0, 100), -32512),
            ((100, 50, -100), -32512),
            ((100, 50, -50), -32512),
            ((100, 50, 0), -32512),
            ((100, 50, 50), -32512),
            ((100, 50, 100), -32512),
            ((100, 100, -100), -32512),
            ((100, 100, -50), -32512),
            ((100, 100, 0), 80),
            ((100, 100, 50), -32512),
            ((100, 100, 100), -32512),
        ];

        for ((x, y, z), result) in values {
            assert_eq!(
                WorldAquiferSampler::get_fluid_block_y(x, y, z, &level, 80, false, &mut router,),
                result
            );
        }
    }

    #[test]
    #[expect(clippy::too_many_lines, clippy::large_stack_arrays)]
    fn get_fluid_level() {
        let (aquifer, mut router, mut height_estimator) = create_aquifer(&PROTO_ROUTER);
        let values = [
            ((-100, -100, -100), (-32512, LAVA_BLOCK)),
            ((-100, -100, -50), (-32512, LAVA_BLOCK)),
            ((-100, -100, 0), (-32512, LAVA_BLOCK)),
            ((-100, -100, 50), (-32512, LAVA_BLOCK)),
            ((-100, -100, 100), (-32512, LAVA_BLOCK)),
            ((-100, -50, -100), (-32512, WATER_BLOCK)),
            ((-100, -50, -50), (-63, LAVA_BLOCK)),
            ((-100, -50, 0), (-63, LAVA_BLOCK)),
            ((-100, -50, 50), (-63, LAVA_BLOCK)),
            ((-100, -50, 100), (-32512, WATER_BLOCK)),
            ((-100, 0, -100), (-32512, WATER_BLOCK)),
            ((-100, 0, -50), (-32512, WATER_BLOCK)),
            ((-100, 0, 0), (-32512, WATER_BLOCK)),
            ((-100, 0, 50), (-32512, WATER_BLOCK)),
            ((-100, 0, 100), (-32512, WATER_BLOCK)),
            ((-100, 50, -100), (-32512, WATER_BLOCK)),
            ((-100, 50, -50), (63, WATER_BLOCK)),
            ((-100, 50, 0), (63, WATER_BLOCK)),
            ((-100, 50, 50), (-32512, WATER_BLOCK)),
            ((-100, 50, 100), (63, WATER_BLOCK)),
            ((-100, 100, -100), (63, WATER_BLOCK)),
            ((-100, 100, -50), (63, WATER_BLOCK)),
            ((-100, 100, 0), (63, WATER_BLOCK)),
            ((-100, 100, 50), (63, WATER_BLOCK)),
            ((-100, 100, 100), (63, WATER_BLOCK)),
            ((-50, -100, -100), (-32512, LAVA_BLOCK)),
            ((-50, -100, -50), (-32512, LAVA_BLOCK)),
            ((-50, -100, 0), (-32512, LAVA_BLOCK)),
            ((-50, -100, 50), (-32512, LAVA_BLOCK)),
            ((-50, -100, 100), (-32512, LAVA_BLOCK)),
            ((-50, -50, -100), (-32512, WATER_BLOCK)),
            ((-50, -50, -50), (-32512, WATER_BLOCK)),
            ((-50, -50, 0), (-32512, WATER_BLOCK)),
            ((-50, -50, 50), (-32512, WATER_BLOCK)),
            ((-50, -50, 100), (-32512, WATER_BLOCK)),
            ((-50, 0, -100), (-32512, WATER_BLOCK)),
            ((-50, 0, -50), (-32512, WATER_BLOCK)),
            ((-50, 0, 0), (-32512, WATER_BLOCK)),
            ((-50, 0, 50), (-32512, WATER_BLOCK)),
            ((-50, 0, 100), (-32512, WATER_BLOCK)),
            ((-50, 50, -100), (-32512, WATER_BLOCK)),
            ((-50, 50, -50), (63, WATER_BLOCK)),
            ((-50, 50, 0), (63, WATER_BLOCK)),
            ((-50, 50, 50), (-32512, WATER_BLOCK)),
            ((-50, 50, 100), (63, WATER_BLOCK)),
            ((-50, 100, -100), (63, WATER_BLOCK)),
            ((-50, 100, -50), (63, WATER_BLOCK)),
            ((-50, 100, 0), (63, WATER_BLOCK)),
            ((-50, 100, 50), (63, WATER_BLOCK)),
            ((-50, 100, 100), (63, WATER_BLOCK)),
            ((0, -100, -100), (-32512, LAVA_BLOCK)),
            ((0, -100, -50), (-32512, LAVA_BLOCK)),
            ((0, -100, 0), (-32512, LAVA_BLOCK)),
            ((0, -100, 50), (-32512, LAVA_BLOCK)),
            ((0, -100, 100), (-32512, LAVA_BLOCK)),
            ((0, -50, -100), (-32512, WATER_BLOCK)),
            ((0, -50, -50), (-32512, WATER_BLOCK)),
            ((0, -50, 0), (-32512, WATER_BLOCK)),
            ((0, -50, 50), (-32512, WATER_BLOCK)),
            ((0, -50, 100), (-32512, WATER_BLOCK)),
            ((0, 0, -100), (-32512, WATER_BLOCK)),
            ((0, 0, -50), (-32512, WATER_BLOCK)),
            ((0, 0, 0), (-32512, WATER_BLOCK)),
            ((0, 0, 50), (-32512, WATER_BLOCK)),
            ((0, 0, 100), (-32512, WATER_BLOCK)),
            ((0, 50, -100), (-32512, WATER_BLOCK)),
            ((0, 50, -50), (63, WATER_BLOCK)),
            ((0, 50, 0), (63, WATER_BLOCK)),
            ((0, 50, 50), (-32512, WATER_BLOCK)),
            ((0, 50, 100), (-32512, WATER_BLOCK)),
            ((0, 100, -100), (63, WATER_BLOCK)),
            ((0, 100, -50), (63, WATER_BLOCK)),
            ((0, 100, 0), (63, WATER_BLOCK)),
            ((0, 100, 50), (63, WATER_BLOCK)),
            ((0, 100, 100), (63, WATER_BLOCK)),
            ((50, -100, -100), (-32512, LAVA_BLOCK)),
            ((50, -100, -50), (-32512, LAVA_BLOCK)),
            ((50, -100, 0), (-32512, LAVA_BLOCK)),
            ((50, -100, 50), (-32512, LAVA_BLOCK)),
            ((50, -100, 100), (-100, LAVA_BLOCK)),
            ((50, -50, -100), (-32512, WATER_BLOCK)),
            ((50, -50, -50), (-32512, WATER_BLOCK)),
            ((50, -50, 0), (-32512, WATER_BLOCK)),
            ((50, -50, 50), (-32512, WATER_BLOCK)),
            ((50, -50, 100), (-60, WATER_BLOCK)),
            ((50, 0, -100), (-32512, WATER_BLOCK)),
            ((50, 0, -50), (-32512, WATER_BLOCK)),
            ((50, 0, 0), (-32512, WATER_BLOCK)),
            ((50, 0, 50), (-32512, WATER_BLOCK)),
            ((50, 0, 100), (-32512, WATER_BLOCK)),
            ((50, 50, -100), (-32512, WATER_BLOCK)),
            ((50, 50, -50), (63, WATER_BLOCK)),
            ((50, 50, 0), (63, WATER_BLOCK)),
            ((50, 50, 50), (63, WATER_BLOCK)),
            ((50, 50, 100), (-32512, WATER_BLOCK)),
            ((50, 100, -100), (-32512, WATER_BLOCK)),
            ((50, 100, -50), (63, WATER_BLOCK)),
            ((50, 100, 0), (63, WATER_BLOCK)),
            ((50, 100, 50), (63, WATER_BLOCK)),
            ((50, 100, 100), (63, WATER_BLOCK)),
            ((100, -100, -100), (-32512, LAVA_BLOCK)),
            ((100, -100, -50), (-32512, LAVA_BLOCK)),
            ((100, -100, 0), (-32512, LAVA_BLOCK)),
            ((100, -100, 50), (-103, LAVA_BLOCK)),
            ((100, -100, 100), (-100, LAVA_BLOCK)),
            ((100, -50, -100), (-32512, WATER_BLOCK)),
            ((100, -50, -50), (-32512, WATER_BLOCK)),
            ((100, -50, 0), (-32512, WATER_BLOCK)),
            ((100, -50, 50), (-32512, WATER_BLOCK)),
            ((100, -50, 100), (-60, LAVA_BLOCK)),
            ((100, 0, -100), (-32512, WATER_BLOCK)),
            ((100, 0, -50), (-32512, WATER_BLOCK)),
            ((100, 0, 0), (-32512, WATER_BLOCK)),
            ((100, 0, 50), (-32512, WATER_BLOCK)),
            ((100, 0, 100), (-32512, WATER_BLOCK)),
            ((100, 50, -100), (63, WATER_BLOCK)),
            ((100, 50, -50), (63, WATER_BLOCK)),
            ((100, 50, 0), (63, WATER_BLOCK)),
            ((100, 50, 50), (63, WATER_BLOCK)),
            ((100, 50, 100), (-32512, WATER_BLOCK)),
            ((100, 100, -100), (63, WATER_BLOCK)),
            ((100, 100, -50), (63, WATER_BLOCK)),
            ((100, 100, 0), (63, WATER_BLOCK)),
            ((100, 100, 50), (63, WATER_BLOCK)),
            ((100, 100, 100), (63, WATER_BLOCK)),
        ];

        let fluid_level_sampler = &aquifer.fluid_level_sampler;
        for ((x, y, z), (y1, state)) in values {
            let level = WorldAquiferSampler::get_fluid_level(
                fluid_level_sampler,
                x,
                y,
                z,
                &mut router,
                &mut height_estimator,
            );
            assert_eq!(level.max_y, y1, "Failed at x={x}, y={y}, z={z}");
            assert_eq!(level.block, &state);
        }
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn calculate_density() {
        let (_, mut router, _) = create_aquifer(&PROTO_ROUTER);

        let values = [
            ((-100, -100, -100, 0, 0), 0.0),
            ((-100, -100, -50, 50, 0), -19.3),
            ((-100, -100, 0, 0, 0), 0.0),
            ((-100, -100, 50, 50, 0), -19.3),
            ((-100, -100, 100, 0, 0), 0.0),
            ((-100, -50, -100, 0, 0), 0.0),
            ((-100, -50, -50, 50, 0), -9.3),
            ((-100, -50, 0, 0, 0), 0.0),
            ((-100, -50, 50, 50, 0), -9.3),
            ((-100, -50, 100, 0, 0), 0.0),
            ((-100, 0, -100, 0, 0), 0.0),
            ((-100, 0, -50, -50, 0), 0.20838508),
            ((-100, 0, 0, 0, 0), 0.0),
            ((-100, 0, 50, 50, 0), 2.069189),
            ((-100, 0, 100, 0, 0), 0.0),
            ((-100, 50, -100, 0, 0), 0.0),
            ((-100, 50, -50, -50, 0), -40.4),
            ((-100, 50, 0, 0, 0), 0.0),
            ((-100, 50, 50, -50, 0), -40.4),
            ((-100, 50, 100, 0, 0), 0.0),
            ((-100, 100, -100, 0, 0), 0.0),
            ((-100, 100, -50, -50, 0), -80.4),
            ((-100, 100, 0, 0, 0), 0.0),
            ((-100, 100, 50, -50, 0), -80.4),
            ((-100, 100, 100, 0, 0), 0.0),
            ((-50, -100, -100, 0, 50), -19.3),
            ((-50, -100, -50, 50, 50), 0.0),
            ((-50, -100, 0, 0, -50), -9.3),
            ((-50, -100, 50, 50, -50), -9.3),
            ((-50, -100, 100, 0, -50), -9.3),
            ((-50, -50, -100, 0, 50), -9.3),
            ((-50, -50, -50, 50, 50), 0.0),
            ((-50, -50, 0, 0, -50), 2.2042949518442185),
            ((-50, -50, 50, 50, -50), 1.8767275908406176),
            ((-50, -50, 100, 0, -50), 2.3399656359995133),
            ((-50, 0, -100, 0, -50), -0.08405951),
            ((-50, 0, -50, -50, -50), 0.0),
            ((-50, 0, 0, 0, -50), 0.3902410585192353),
            ((-50, 0, 50, 50, -50), 66.0),
            ((-50, 0, 100, 0, -50), -0.7930165090675787),
            ((-50, 50, -100, 0, -50), -40.4),
            ((-50, 50, -50, -50, -50), 0.0),
            ((-50, 50, 0, 0, -50), -40.4),
            ((-50, 50, 50, -50, 50), -0.35570822400215646),
            ((-50, 50, 100, 0, 50), -0.16770224497207317),
            ((-50, 100, -100, 0, -50), -80.4),
            ((-50, 100, -50, -50, -50), 0.0),
            ((-50, 100, 0, 0, -50), -80.4),
            ((-50, 100, 50, -50, 50), -40.4),
            ((-50, 100, 100, 0, 50), -40.4),
            ((0, -100, -100, 0, 0), 0.0),
            ((0, -100, -50, -50, 0), -9.3),
            ((0, -100, 0, 0, 0), 0.0),
            ((0, -100, 50, 50, 0), -19.3),
            ((0, -100, 100, 0, 0), 0.0),
            ((0, -50, -100, 0, 0), 0.0),
            ((0, -50, -50, -50, 0), 2.857141340264507),
            ((0, -50, 0, 0, 0), 0.0),
            ((0, -50, 50, 50, 0), -9.3),
            ((0, -50, 100, 0, 0), 0.0),
            ((0, 0, -100, 0, 0), 0.0),
            ((0, 0, -50, -50, 0), -0.1361016501707068),
            ((0, 0, 0, 0, 0), 0.0),
            ((0, 0, 50, 50, 0), 1.9841279541408636),
            ((0, 0, 100, 0, 0), 0.0),
            ((0, 50, -100, 0, 0), 0.0),
            ((0, 50, -50, -50, 0), -40.4),
            ((0, 50, 0, 0, 0), 0.0),
            ((0, 50, 50, 50, 0), -0.36331007530382964),
            ((0, 50, 100, 0, 0), 0.0),
            ((0, 100, -100, 0, 0), 0.0),
            ((0, 100, -50, -50, 0), -80.4),
            ((0, 100, 0, 0, 0), 0.0),
            ((0, 100, 50, 50, 0), -40.4),
            ((0, 100, 100, 0, 0), 0.0),
            ((50, -100, -100, 0, 50), -19.3),
            ((50, -100, -50, -50, 50), -9.3),
            ((50, -100, 0, 0, 50), -19.3),
            ((50, -100, 50, -50, -50), 0.0),
            ((50, -100, 100, 0, -50), -9.3),
            ((50, -50, -100, 0, 50), -9.3),
            ((50, -50, -50, -50, 50), 1.619242225388449),
            ((50, -50, 0, 0, 50), -9.3),
            ((50, -50, 50, -50, -50), 0.0),
            ((50, -50, 100, 0, -50), 2.1561171703198188),
            ((50, 0, -100, 0, 50), 2.6298865590685954),
            ((50, 0, -50, -50, 50), 66.0),
            ((50, 0, 0, 0, 50), 2.572198917833846),
            ((50, 0, 50, 50, 50), 0.0),
            ((50, 0, 100, 0, 50), 2.082884998883258),
            ((50, 50, -100, 0, -50), -40.4),
            ((50, 50, -50, 50, -50), -0.1894344852785401),
            ((50, 50, 0, 0, 50), -0.7155260733519367),
            ((50, 50, 50, 50, 50), 0.0),
            ((50, 50, 100, 0, 50), -0.4132183490530098),
            ((50, 100, -100, 0, -50), -80.4),
            ((50, 100, -50, 50, -50), -40.4),
            ((50, 100, 0, 0, 50), -40.4),
            ((50, 100, 50, 50, 50), 0.0),
            ((50, 100, 100, 0, 50), -40.4),
            ((100, -100, -100, 0, 0), 0.0),
            ((100, -100, -50, -50, 0), -9.3),
            ((100, -100, 0, 0, 0), 0.0),
            ((100, -100, 50, -50, 0), -9.3),
            ((100, -100, 100, 0, 0), 0.0),
            ((100, -50, -100, 0, 0), 0.0),
            ((100, -50, -50, -50, 0), 1.6711026207576742),
            ((100, -50, 0, 0, 0), 0.0),
            ((100, -50, 50, -50, 0), 2.042353012197518),
            ((100, -50, 100, 0, 0), 0.0),
            ((100, 0, -100, 0, 0), 0.0),
            ((100, 0, -50, -50, 0), 0.3145492757856567),
            ((100, 0, 0, 0, 0), 0.0),
            ((100, 0, 50, 50, 0), 2.27260703684609),
            ((100, 0, 100, 0, 0), 0.0),
            ((100, 50, -100, 0, 0), 0.0),
            ((100, 50, -50, 50, 0), -0.16949328993376553),
            ((100, 50, 0, 0, 0), 0.0),
            ((100, 50, 50, 50, 0), 0.5196380801381327),
            ((100, 50, 100, 0, 0), 0.0),
            ((100, 100, -100, 0, 0), 0.0),
            ((100, 100, -50, 50, 0), -40.4),
            ((100, 100, 0, 0, 0), 0.0),
            ((100, 100, 50, 50, 0), -40.4),
            ((100, 100, 100, 0, 0), 0.0),
        ];

        for ((x, y, z, h1, h2), result) in values {
            let level1 = FluidLevel::new(h1, &WATER_BLOCK);
            let level2 = FluidLevel::new(h2, &WATER_BLOCK);
            let pos = Vector3::new(x, y, z);
            let mut sample = None;

            let calculated = WorldAquiferSampler::calculate_density(
                &mut sample,
                &pos,
                &mut router,
                &level1,
                &level2,
            );
            assert!(
                (calculated - result as f32).abs() < 1e-4,
                "Failed at pos={pos:?}: got {calculated}, expected {result}"
            );
        }
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn apply() {
        let (mut aquifer, mut router, mut height_estimator) = create_aquifer(&PROTO_ROUTER);
        let values = [
            ((112, -100, 64, 0.037482421875), None),
            ((112, -100, 66, 0.037482421875), None),
            ((112, -100, 68, 0.037482421875), None),
            ((112, -100, 70, 0.037482421875), None),
            ((112, -100, 72, 0.037482421875), None),
            ((112, -100, 74, 0.037482421875), None),
            ((112, -80, 64, 0.037482421875), None),
            ((112, -80, 66, 0.037482421875), None),
            ((112, -80, 68, 0.037482421875), None),
            ((112, -80, 70, 0.037482421875), None),
            ((112, -80, 72, 0.037482421875), None),
            ((112, -80, 74, 0.037482421875), None),
            ((112, -60, 64, 0.04861063447117113), None),
            ((112, -60, 66, 0.04924175767418443), None),
            ((112, -60, 68, 0.04989611436947345), None),
            ((112, -60, 70, 0.0505756649980066), None),
            ((112, -60, 72, 0.051280297037227154), None),
            ((112, -60, 74, 0.05200473277817172), None),
            ((112, -40, 64, 0.10768778489063564), None),
            ((112, -40, 66, 0.11167582884587932), None),
            ((112, -40, 68, 0.1150242394949102), None),
            ((112, -40, 70, 0.11846243756482717), None),
            ((112, -40, 72, 0.12198087391634192), None),
            ((112, -40, 74, 0.12558796524209848), None),
            ((112, -20, 64, 0.10797485850904144), None),
            ((112, -20, 66, 0.10725848123542484), None),
            ((112, -20, 68, 0.1061187765379769), None),
            ((112, -20, 70, 0.10630527141203541), None),
            ((112, -20, 72, 0.10955530075188523), None),
            ((112, -20, 74, 0.11296050502041746), None),
            ((112, 0, 64, -0.0016242211141160837), None),
            ((112, 0, 66, -1.8270827225992477E-4), None),
            ((112, 0, 68, 0.0013878562706830444), None),
            ((112, 0, 70, 0.0030297756784707407), None),
            ((112, 0, 72, 0.004722310162617811), None),
            ((112, 0, 74, 0.0064699315064971315), None),
            ((112, 20, 64, 0.042774410930765096), None),
            ((112, 20, 66, 0.040191327400772414), None),
            ((112, 20, 68, 0.0375637494138927), None),
            ((112, 20, 70, 0.03485919313914573), None),
            ((112, 20, 72, 0.032058901444915404), None),
            ((112, 20, 74, 0.029170651813548235), None),
            ((112, 40, 64, 0.011596925999172775), None),
            ((112, 40, 66, 0.014957019593043965), None),
            ((112, 40, 68, 0.01827627643898028), None),
            ((112, 40, 70, 0.021477214738188897), None),
            ((112, 40, 72, 0.02448508577325224), None),
            ((112, 40, 74, 0.027262647782191486), None),
            ((112, 60, 64, 0.14338446306313316), None),
            ((112, 60, 66, 0.16772904485726645), None),
            ((112, 60, 68, 0.1756309873589998), None),
            ((112, 60, 70, 0.1782686032102433), None),
            ((112, 60, 72, 0.18822148746793055), None),
            ((112, 60, 74, 0.20387997189913717), None),
            ((112, 80, 64, -0.28931054817132484), Some(BlockStateId::AIR)),
            ((112, 80, 66, -0.2808098154769529), Some(BlockStateId::AIR)),
            ((112, 80, 68, -0.2806908647477032), Some(BlockStateId::AIR)),
            ((112, 80, 70, -0.28068300576359284), Some(BlockStateId::AIR)),
            ((112, 80, 72, -0.2805878392398348), Some(BlockStateId::AIR)),
            ((112, 80, 74, -0.27824504138444317), Some(BlockStateId::AIR)),
            ((112, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((112, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((112, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((112, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((112, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((112, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((114, -100, 64, 0.037482421875), None),
            ((114, -100, 66, 0.037482421875), None),
            ((114, -100, 68, 0.037482421875), None),
            ((114, -100, 70, 0.037482421875), None),
            ((114, -100, 72, 0.037482421875), None),
            ((114, -100, 74, 0.037482421875), None),
            ((114, -80, 64, 0.037482421875), None),
            ((114, -80, 66, 0.037482421875), None),
            ((114, -80, 68, 0.037482421875), None),
            ((114, -80, 70, 0.037482421875), None),
            ((114, -80, 72, 0.037482421875), None),
            ((114, -80, 74, 0.037482421875), None),
            ((114, -60, 64, 0.0491033911468506), None),
            ((114, -60, 66, 0.04974948234981454), None),
            ((114, -60, 68, 0.05041864489941496), None),
            ((114, -60, 70, 0.051112999802414315), None),
            ((114, -60, 72, 0.051832684146704056), None),
            ((114, -60, 74, 0.05257231446254198), None),
            ((114, -40, 64, 0.1122919611041932), None),
            ((114, -40, 66, 0.11636247433302638), None),
            ((114, -40, 68, 0.11979640774332366), None),
            ((114, -40, 70, 0.12330055500715384), None),
            ((114, -40, 72, 0.1268619579414046), None),
            ((114, -40, 74, 0.13048474950215), None),
            ((114, -20, 64, 0.10435296791344484), None),
            ((114, -20, 66, 0.10558672714675042), None),
            ((114, -20, 68, 0.10831868013423275), None),
            ((114, -20, 70, 0.11121282163190734), None),
            ((114, -20, 72, 0.11433776346079558), None),
            ((114, -20, 74, 0.11770444723497474), None),
            (
                (114, 0, 64, -0.0026209759846139574),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (114, 0, 66, -0.0011869543056835608),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((114, 0, 68, 3.9347454816496854E-4), None),
            ((114, 0, 70, 0.002068623223791626), None),
            ((114, 0, 72, 0.0038193250297024243), None),
            ((114, 0, 74, 0.005646396361630968), None),
            ((114, 20, 64, 0.04183884597405475), None),
            ((114, 20, 66, 0.039334239558802865), None),
            ((114, 20, 68, 0.0367933735261107), None),
            ((114, 20, 70, 0.03417828296442246), None),
            ((114, 20, 72, 0.03146119496538579), None),
            ((114, 20, 74, 0.028640178813057193), None),
            ((114, 40, 64, 0.0011727557986376189), None),
            ((114, 40, 66, 0.004478197250912497), None),
            ((114, 40, 68, 0.007807656734373648), None),
            ((114, 40, 70, 0.0110982528501824), None),
            ((114, 40, 72, 0.014287968294347897), None),
            ((114, 40, 74, 0.017340060385442255), None),
            ((114, 60, 64, 0.057307692379898946), None),
            ((114, 60, 66, 0.07909878599088975), None),
            ((114, 60, 68, 0.09103769264897049), None),
            ((114, 60, 70, 0.10529675531043547), None),
            ((114, 60, 72, 0.1261191394093652), None),
            ((114, 60, 74, 0.15323465023530602), None),
            ((114, 80, 64, -0.3135251519473628), Some(BlockStateId::AIR)),
            ((114, 80, 66, -0.3092766951165722), Some(BlockStateId::AIR)),
            ((114, 80, 68, -0.3063751991759311), Some(BlockStateId::AIR)),
            ((114, 80, 70, -0.3004342091280733), Some(BlockStateId::AIR)),
            ((114, 80, 72, -0.29703745590700253), Some(BlockStateId::AIR)),
            ((114, 80, 74, -0.2920638815250855), Some(BlockStateId::AIR)),
            ((114, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((114, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((114, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((114, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((114, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((114, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((116, -100, 64, 0.037482421875), None),
            ((116, -100, 66, 0.037482421875), None),
            ((116, -100, 68, 0.037482421875), None),
            ((116, -100, 70, 0.037482421875), None),
            ((116, -100, 72, 0.037482421875), None),
            ((116, -100, 74, 0.037482421875), None),
            ((116, -80, 64, 0.037482421875), None),
            ((116, -80, 66, 0.037482421875), None),
            ((116, -80, 68, 0.037482421875), None),
            ((116, -80, 70, 0.037482421875), None),
            ((116, -80, 72, 0.037482421875), None),
            ((116, -80, 74, 0.037482421875), None),
            ((116, -60, 64, 0.049510031628008565), None),
            ((116, -60, 66, 0.0501688864114582), None),
            ((116, -60, 68, 0.05085081029508635), None),
            ((116, -60, 70, 0.051557962654552196), None),
            ((116, -60, 72, 0.05229073376331405), None),
            ((116, -60, 74, 0.05304386684600273), None),
            ((116, -40, 64, 0.11647696380354154), None),
            ((116, -40, 66, 0.12065670598690036), None),
            ((116, -40, 68, 0.124186198423662), None),
            ((116, -40, 70, 0.12776934001653206), None),
            ((116, -40, 72, 0.1313900411197126), None),
            ((116, -40, 74, 0.13504793394752057), None),
            ((116, -20, 64, 0.10797310440989095), None),
            ((116, -20, 66, 0.11052803071968675), None),
            ((116, -20, 68, 0.11313075983384659), None),
            ((116, -20, 70, 0.11589560860382501), None),
            ((116, -20, 72, 0.11889599517563405), None),
            ((116, -20, 74, 0.12214992807094607), None),
            (
                (116, 0, 64, -0.003764380972543319),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (116, 0, 66, -0.002339168705169207),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (116, 0, 68, -7.530784033722614E-4),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((116, 0, 70, 9.517226455286942E-4), None),
            ((116, 0, 72, 0.0027605740566328273), None),
            ((116, 0, 74, 0.0046712919320928475), None),
            ((116, 20, 64, 0.04027812111674997), None),
            ((116, 20, 66, 0.03846080745866824), None),
            ((116, 20, 68, 0.03602535830962611), None),
            ((116, 20, 70, 0.033477031827460015), None),
            ((116, 20, 72, 0.03082854239914883), None),
            ((116, 20, 74, 0.028967404819271153), None),
            ((116, 40, 64, -0.009355588931802767), None),
            (
                (116, 40, 66, -0.006094366713842806),
                Some(BlockStateId::AIR),
            ),
            (
                (116, 40, 68, -0.0027537988904787606),
                Some(BlockStateId::AIR),
            ),
            ((116, 40, 70, 6.165942717199293E-4), None),
            ((116, 40, 72, 0.00396682662711753), None),
            ((116, 40, 74, 0.007260950530417173), None),
            ((116, 60, 64, 0.022624582978071506), None),
            ((116, 60, 66, 0.023942871216082746), None),
            ((116, 60, 68, 0.037192323513527165), None),
            ((116, 60, 70, 0.053305618429865455), None),
            ((116, 60, 72, 0.06694547220363958), None),
            ((116, 60, 74, 0.08711813973093903), None),
            ((116, 80, 64, -0.3326652310213258), Some(BlockStateId::AIR)),
            ((116, 80, 66, -0.32962834810938174), Some(BlockStateId::AIR)),
            ((116, 80, 68, -0.32236370014057947), Some(BlockStateId::AIR)),
            ((116, 80, 70, -0.31670491006554574), Some(BlockStateId::AIR)),
            ((116, 80, 72, -0.3130639601887072), Some(BlockStateId::AIR)),
            ((116, 80, 74, -0.3124769234268471), Some(BlockStateId::AIR)),
            ((116, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((116, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((116, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((116, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((116, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((116, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((118, -100, 64, 0.037482421875), None),
            ((118, -100, 66, 0.037482421875), None),
            ((118, -100, 68, 0.037482421875), None),
            ((118, -100, 70, 0.037482421875), None),
            ((118, -100, 72, 0.037482421875), None),
            ((118, -100, 74, 0.037482421875), None),
            ((118, -80, 64, 0.037482421875), None),
            ((118, -80, 66, 0.037482421875), None),
            ((118, -80, 68, 0.037482421875), None),
            ((118, -80, 70, 0.037482421875), None),
            ((118, -80, 72, 0.037482421875), None),
            ((118, -80, 74, 0.037482421875), None),
            ((118, -60, 64, 0.04983026397203373), None),
            ((118, -60, 66, 0.05049926028532013), None),
            ((118, -60, 68, 0.05119129093033625), None),
            ((118, -60, 70, 0.05190836104462707), None),
            ((118, -60, 72, 0.0526510917415344), None),
            ((118, -60, 74, 0.05341462434689053), None),
            ((118, -40, 64, 0.12023506214440967), None),
            ((118, -40, 66, 0.12453642919562771), None),
            ((118, -40, 68, 0.1281709824736104), None),
            ((118, -40, 70, 0.13184553502467083), None),
            ((118, -40, 72, 0.13554113610267055), None),
            ((118, -40, 74, 0.13925273367632113), None),
            ((118, -20, 64, 0.11282016461369758), None),
            ((118, -20, 66, 0.11526093589883914), None),
            ((118, -20, 68, 0.11774539644635261), None),
            ((118, -20, 70, 0.12038440430256446), None),
            ((118, -20, 72, 0.12325317705242089), None),
            ((118, -20, 74, 0.12637678353248477), None),
            (
                (118, 0, 64, -0.00501589634392619),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (118, 0, 66, -0.003601631485605401),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (118, 0, 68, -0.0020166185756455924),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (118, 0, 70, -2.901294172670075E-4),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((118, 0, 72, 0.0015704124446037308), None),
            ((118, 0, 74, 0.0035605198020311826), None),
            ((118, 20, 64, 0.040232966220497414), None),
            ((118, 20, 66, 0.039486572716430204), None),
            ((118, 20, 68, 0.03885242305023035), None),
            ((118, 20, 70, 0.03837601204655802), None),
            ((118, 20, 72, 0.03770430407795084), None),
            ((118, 20, 74, 0.03707763999605109), None),
            ((118, 40, 64, -0.016298811685686653), None),
            (
                (118, 40, 66, -0.016656636719901533),
                Some(BlockStateId::AIR),
            ),
            ((118, 40, 68, -0.01330299024830442), Some(BlockStateId::AIR)),
            (
                (118, 40, 70, -0.009864486324034218),
                Some(BlockStateId::AIR),
            ),
            (
                (118, 40, 72, -0.006380723268648157),
                Some(BlockStateId::AIR),
            ),
            (
                (118, 40, 74, -0.002886835272463701),
                Some(BlockStateId::AIR),
            ),
            ((118, 60, 64, 0.006086790713922152), None),
            ((118, 60, 66, 0.006014479808113486), None),
            ((118, 60, 68, 0.008953321476532182), None),
            ((118, 60, 70, 0.011915636473415587), None),
            ((118, 60, 72, 0.01001192490238903), None),
            ((118, 60, 74, 0.0075500927486281426), None),
            ((118, 80, 64, -0.3462118919745469), Some(BlockStateId::AIR)),
            ((118, 80, 66, -0.34419241078645835), Some(BlockStateId::AIR)),
            ((118, 80, 68, -0.33580861045450133), Some(BlockStateId::AIR)),
            ((118, 80, 70, -0.33008534054566163), Some(BlockStateId::AIR)),
            ((118, 80, 72, -0.333649815109498), Some(BlockStateId::AIR)),
            ((118, 80, 74, -0.33771329428807284), Some(BlockStateId::AIR)),
            ((118, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((118, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((118, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((118, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((118, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((118, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((120, -100, 64, 0.037482421875), None),
            ((120, -100, 66, 0.037482421875), None),
            ((120, -100, 68, 0.037482421875), None),
            ((120, -100, 70, 0.037482421875), None),
            ((120, -100, 72, 0.037482421875), None),
            ((120, -100, 74, 0.037482421875), None),
            ((120, -80, 64, 0.037482421875), None),
            ((120, -80, 66, 0.037482421875), None),
            ((120, -80, 68, 0.037482421875), None),
            ((120, -80, 70, 0.037482421875), None),
            ((120, -80, 72, 0.037482421875), None),
            ((120, -80, 74, 0.037482421875), None),
            ((120, -60, 64, 0.05006400032487905), None),
            ((120, -60, 66, 0.05074065517392799), None),
            ((120, -60, 68, 0.05144011744518559), None),
            ((120, -60, 70, 0.05216399757431933), None),
            ((120, -60, 72, 0.052913091382129525), None),
            ((120, -60, 74, 0.053683198493088384), None),
            ((120, -40, 64, 0.1235607292468892), None),
            ((120, -40, 66, 0.12798336289135304), None),
            ((120, -40, 68, 0.13173164094126777), None),
            ((120, -40, 70, 0.13550880522456066), None),
            ((120, -40, 72, 0.1392932761010718), None),
            ((120, -40, 74, 0.14307520910884483), None),
            ((120, -20, 64, 0.11746888767713162), None),
            ((120, -20, 66, 0.1198086187834423), None),
            ((120, -20, 68, 0.12218509691580316), None),
            ((120, -20, 70, 0.12469970986670785), None),
            ((120, -20, 72, 0.1274266324562779), None),
            ((120, -20, 74, 0.13039812171785095), None),
            (
                (120, 0, 64, -0.006329576321547214),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 0, 66, -0.004930192503238298),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 0, 68, -0.003355964670343278),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 0, 70, -0.0016206542469077872),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((120, 0, 72, 2.77535008128212E-4), None),
            ((120, 0, 74, 0.002332419553726638), None),
            ((120, 20, 64, 0.04783863627983937), None),
            ((120, 20, 66, 0.04699098011102891), None),
            ((120, 20, 68, 0.046231913852781324), None),
            ((120, 20, 70, 0.04560004002476374), None),
            ((120, 20, 72, 0.04512419653798615), None),
            ((120, 20, 74, 0.04482086018104904), None),
            ((120, 40, 64, -0.017456523705167773), None),
            (
                (120, 40, 66, -0.020044623482270124),
                Some(BlockStateId::AIR),
            ),
            (
                (120, 40, 68, -0.022372181411266172),
                Some(BlockStateId::AIR),
            ),
            (
                (120, 40, 70, -0.020228945291907708),
                Some(BlockStateId::AIR),
            ),
            ((120, 40, 72, -0.01664436674077766), Some(BlockStateId::AIR)),
            (
                (120, 40, 74, -0.013001583733654043),
                Some(BlockStateId::AIR),
            ),
            (
                (120, 60, 64, -0.010805185122555435),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 60, 66, -0.011684313707812422),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 60, 68, -0.007705484690135335),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 60, 70, -0.012326309226980426),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 60, 72, -0.019043795741958334),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (120, 60, 74, -0.023185441889689514),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((120, 80, 64, -0.3611328625547435), Some(BlockStateId::AIR)),
            ((120, 80, 66, -0.3586517592327399), Some(BlockStateId::AIR)),
            ((120, 80, 68, -0.3524534485283812), Some(BlockStateId::AIR)),
            ((120, 80, 70, -0.35323218454039057), Some(BlockStateId::AIR)),
            ((120, 80, 72, -0.36213549677301105), Some(BlockStateId::AIR)),
            ((120, 80, 74, -0.3684474143996314), Some(BlockStateId::AIR)),
            ((120, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((120, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((120, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((120, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((120, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((120, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((122, -100, 64, 0.037482421875), None),
            ((122, -100, 66, 0.037482421875), None),
            ((122, -100, 68, 0.037482421875), None),
            ((122, -100, 70, 0.037482421875), None),
            ((122, -100, 72, 0.037482421875), None),
            ((122, -100, 74, 0.037482421875), None),
            ((122, -80, 64, 0.037482421875), None),
            ((122, -80, 66, 0.037482421875), None),
            ((122, -80, 68, 0.037482421875), None),
            ((122, -80, 70, 0.037482421875), None),
            ((122, -80, 72, 0.037482421875), None),
            ((122, -80, 74, 0.037482421875), None),
            ((122, -60, 64, 0.050211152183993704), None),
            ((122, -60, 66, 0.05089355899866971), None),
            ((122, -60, 68, 0.05159826596516877), None),
            ((122, -60, 70, 0.05232622949491639), None),
            ((122, -60, 72, 0.053078329171471185), None),
            ((122, -60, 74, 0.05385122904837061), None),
            ((122, -40, 64, 0.12644943947294945), None),
            ((122, -40, 66, 0.13095960991588632), None),
            ((122, -40, 68, 0.13485451601704876), None),
            ((122, -40, 70, 0.13874405974643175), None),
            ((122, -40, 72, 0.1426292409194739), None),
            ((122, -40, 74, 0.14649538659711875), None),
            ((122, -20, 64, 0.12191638116406471), None),
            ((122, -20, 66, 0.12416901766463509), None),
            ((122, -20, 68, 0.1264480340172126), None),
            ((122, -20, 70, 0.12884021810202248), None),
            ((122, -20, 72, 0.13141636494496137), None),
            ((122, -20, 74, 0.13421609155559988), None),
            (
                (122, 0, 64, -0.007667256303541582),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 0, 66, -0.006288822820341533),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 0, 68, -0.004737470102527975),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 0, 70, -0.0030099389619020873),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 0, 72, -0.0010942861750551764),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((122, 0, 74, 0.001001992078975999), None),
            ((122, 20, 64, 0.05535892661135848), None),
            ((122, 20, 66, 0.05444413322973901), None),
            ((122, 20, 68, 0.05359719969130291), None),
            ((122, 20, 70, 0.05284624631887433), None),
            ((122, 20, 72, 0.052209127741325245), None),
            ((122, 20, 74, 0.05170112238940831), None),
            ((122, 40, 64, -0.013498316953033454), None),
            (
                (122, 40, 66, -0.016896390550754353),
                Some(BlockStateId::AIR),
            ),
            ((122, 40, 68, -0.01994683889106233), Some(BlockStateId::AIR)),
            (
                (122, 40, 70, -0.022658183924480487),
                Some(BlockStateId::AIR),
            ),
            ((122, 40, 72, -0.02460705550987633), Some(BlockStateId::AIR)),
            ((122, 40, 74, -0.02133677750482264), None),
            (
                (122, 60, 64, -0.02580014098083049),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 60, 66, -0.027410062228040422),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 60, 68, -0.02425659570836858),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 60, 70, -0.03261718168256943),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 60, 72, -0.04369665936638442),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (122, 60, 74, -0.04490159197647781),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((122, 80, 64, -0.37247525946547166), Some(BlockStateId::AIR)),
            ((122, 80, 66, -0.3727266378002749), Some(BlockStateId::AIR)),
            ((122, 80, 68, -0.36804742745663505), Some(BlockStateId::AIR)),
            ((122, 80, 70, -0.3736723706537362), Some(BlockStateId::AIR)),
            ((122, 80, 72, -0.3860951288334311), Some(BlockStateId::AIR)),
            ((122, 80, 74, -0.3923721309133264), Some(BlockStateId::AIR)),
            ((122, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((122, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((122, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((122, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((122, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((122, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((124, -100, 64, 0.037482421875), None),
            ((124, -100, 66, 0.037482421875), None),
            ((124, -100, 68, 0.037482421875), None),
            ((124, -100, 70, 0.037482421875), None),
            ((124, -100, 72, 0.037482421875), None),
            ((124, -100, 74, 0.037482421875), None),
            ((124, -80, 64, 0.037482421875), None),
            ((124, -80, 66, 0.037482421875), None),
            ((124, -80, 68, 0.037482421875), None),
            ((124, -80, 70, 0.037482421875), None),
            ((124, -80, 72, 0.037482421875), None),
            ((124, -80, 74, 0.037482421875), None),
            ((124, -60, 64, 0.05027131800090962), None),
            ((124, -60, 66, 0.0509584844305151), None),
            ((124, -60, 68, 0.05166719216129481), None),
            ((124, -60, 70, 0.05239749814810798), None),
            ((124, -60, 72, 0.053150241639753654), None),
            ((124, -60, 74, 0.053923063702221205), None),
            ((124, -40, 64, 0.1288961855391929), None),
            ((124, -40, 66, 0.13348604127036617), None),
            ((124, -40, 68, 0.13753360917037172), None),
            ((124, -40, 70, 0.1415440368478666), None),
            ((124, -40, 72, 0.1455395599824845), None),
            ((124, -40, 74, 0.1495006614184435), None),
            ((124, -20, 64, 0.12612367959767024), None),
            ((124, -20, 66, 0.12830319402402945), None),
            ((124, -20, 68, 0.1304960062341348), None),
            ((124, -20, 70, 0.1327707947453995), None),
            ((124, -20, 72, 0.13519345838131658), None),
            ((124, -20, 74, 0.13781110986582973), None),
            (
                (124, 0, 64, -0.009009809178163559),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 0, 66, -0.007660237459532607),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 0, 68, -0.0061446463166489424),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 0, 70, -0.004442459854201204),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 0, 72, -0.0025318494505197223),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((124, 0, 74, -4.216225767843497E-4), None),
            ((124, 20, 64, 0.06277697412858188), None),
            ((124, 20, 66, 0.06182400117210263), None),
            ((124, 20, 68, 0.060920470163534336), None),
            ((124, 20, 70, 0.06008166953195572), None),
            ((124, 20, 72, 0.05931163578048011), None),
            ((124, 20, 74, 0.05862261977236657), None),
            ((124, 40, 64, -0.004596793013348681), None),
            ((124, 40, 66, -0.007881293688553023), None),
            ((124, 40, 68, -0.010851313478373932), None),
            (
                (124, 40, 70, -0.013513605008223933),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 40, 72, -0.015880866729427373),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 40, 74, -0.017978317799117856),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 60, 64, -0.033729060298063454),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 60, 66, -0.04062740064249005),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 60, 68, -0.03660634922712756),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 60, 70, -0.04106936165998065),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 60, 72, -0.048715160337165046),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (124, 60, 74, -0.053817378732386144),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((124, 80, 64, -0.378513110274629), Some(BlockStateId::AIR)),
            ((124, 80, 66, -0.37887533037235366), Some(BlockStateId::AIR)),
            ((124, 80, 68, -0.3755672366866089), Some(BlockStateId::AIR)),
            ((124, 80, 70, -0.3806264904596738), Some(BlockStateId::AIR)),
            ((124, 80, 72, -0.39139114552312176), Some(BlockStateId::AIR)),
            ((124, 80, 74, -0.39905004304932734), Some(BlockStateId::AIR)),
            ((124, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((124, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((124, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((124, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((124, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((124, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((126, -100, 64, 0.037482421875), None),
            ((126, -100, 66, 0.037482421875), None),
            ((126, -100, 68, 0.037482421875), None),
            ((126, -100, 70, 0.037482421875), None),
            ((126, -100, 72, 0.037482421875), None),
            ((126, -100, 74, 0.037482421875), None),
            ((126, -80, 64, 0.037482421875), None),
            ((126, -80, 66, 0.037482421875), None),
            ((126, -80, 68, 0.037482421875), None),
            ((126, -80, 70, 0.037482421875), None),
            ((126, -80, 72, 0.037482421875), None),
            ((126, -80, 74, 0.037482421875), None),
            ((126, -60, 64, 0.05024330978368198), None),
            ((126, -60, 66, 0.05093542123713047), None),
            ((126, -60, 68, 0.05164825745773993), None),
            ((126, -60, 70, 0.052380776473173525), None),
            ((126, -60, 72, 0.053133618951577574), None),
            ((126, -60, 74, 0.05390538149459787), None),
            ((126, -40, 64, 0.1308942633558083), None),
            ((126, -40, 66, 0.1355722846035891), None),
            ((126, -40, 68, 0.13977234300629068), None),
            ((126, -40, 70, 0.14391148475400958), None),
            ((126, -40, 72, 0.1480252139578508), None),
            ((126, -40, 74, 0.15208907413316627), None),
            ((126, -20, 64, 0.13001056656809973), None),
            ((126, -20, 66, 0.13213006749070327), None),
            ((126, -20, 68, 0.1342494739710899), None),
            ((126, -20, 70, 0.13641807828631622), None),
            ((126, -20, 72, 0.13869641277763253), None),
            ((126, -20, 74, 0.1411390651002113), None),
            (
                (126, 0, 64, -0.010355206926252296),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 0, 66, -0.009043874021560911),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 0, 68, -0.007576245457331987),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 0, 70, -0.005915269354878528),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 0, 72, -0.0040306175772153365),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 0, 74, -0.0019328609472880898),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((126, 20, 64, 0.0700499260773044), None),
            ((126, 20, 66, 0.06908003164862005), None),
            ((126, 20, 68, 0.0681425614589177), None),
            ((126, 20, 70, 0.06723915989832648), None),
            ((126, 20, 72, 0.066359174495176), None),
            ((126, 20, 74, 0.06551116407146489), None),
            ((126, 40, 64, 0.004497597038868666), None),
            ((126, 40, 66, 0.0013502912778844962), None),
            (
                (126, 40, 68, -0.0015191728313191184),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 40, 70, -0.0041188588354404134),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 40, 72, -0.006463772144671846),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 40, 74, -0.008581034519921562),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 60, 64, -0.03471424652823008),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 60, 66, -0.04732045558891548),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 60, 68, -0.04568337003176991),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 60, 70, -0.0428377824231183),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 60, 72, -0.04738820166968918),
                Some(WATER_BLOCK.default_state.id),
            ),
            (
                (126, 60, 74, -0.05663750895047857),
                Some(WATER_BLOCK.default_state.id),
            ),
            ((126, 80, 64, -0.37931742687180287), Some(BlockStateId::AIR)),
            ((126, 80, 66, -0.38265481838544235), Some(BlockStateId::AIR)),
            ((126, 80, 68, -0.3808041835281554), Some(BlockStateId::AIR)),
            ((126, 80, 70, -0.38160238129796925), Some(BlockStateId::AIR)),
            ((126, 80, 72, -0.387746448733821), Some(BlockStateId::AIR)),
            ((126, 80, 74, -0.3990668807989283), Some(BlockStateId::AIR)),
            ((126, 100, 64, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((126, 100, 66, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((126, 100, 68, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((126, 100, 70, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((126, 100, 72, -0.4583333333333333), Some(BlockStateId::AIR)),
            ((126, 100, 74, -0.4583333333333333), Some(BlockStateId::AIR)),
        ];

        for ((x, y, z, sample), result) in values {
            let pos = Vector3::new(x, y, z);
            assert_eq!(
                aquifer
                    .apply_internal(&mut router, &pos, &mut height_estimator, sample)
                    .0,
                result.map(pumpkin_data::BlockStateId::to_state)
            );
        }
    }
}
