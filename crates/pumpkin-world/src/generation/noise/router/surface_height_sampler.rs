use std::cell::RefCell;

use pumpkin_data::noise_router::WrapperType;
use pumpkin_util::math::vector3::Vector3;
use rustc_hash::FxHashMap;

use crate::generation::{biome_coords, positions::chunk_pos};

use super::{
    chunk_density_function::{Cache, ChunkSpecificNoiseFunctionComponent},
    chunk_noise_router::ChunkNoiseFunctionComponent,
    density_function::{NoiseFunctionComponentRange, PassThrough},
    proto_noise_router::{
        BEARDIFIER_ZERO_CONSTANT, ProtoNoiseFunctionComponent, ProtoSurfaceEstimator,
    },
};

pub struct SurfaceHeightSamplerBuilderOptions {
    // Minimum y level to check
    minimum_y: i32,
    // Maximum y level to check
    maximum_y: i32,
    y_level_step_count: usize,
}

impl SurfaceHeightSamplerBuilderOptions {
    #[must_use]
    pub const fn new(minimum_y: i32, maximum_y: i32, y_level_step_count: usize) -> Self {
        Self {
            minimum_y,
            maximum_y,
            y_level_step_count,
        }
    }
}

pub struct SurfaceHeightEstimateSampler<'a> {
    minimum_y: i32,
    maximum_y: i32,
    y_level_step_count: usize,

    base: &'a ProtoSurfaceEstimator,
    component_stack: Option<Box<[ChunkNoiseFunctionComponent<'a>]>>,

    // TODO: Can this be a flat map? I think the aquifer sampler samples outside of the chunk
    cache: FxHashMap<u64, i32>,
}

/// Columns per side of [`SharedHeights`], one every 4 blocks: 512 blocks.
const SHARED_SIDE: usize = 128;

/// Everything an estimate depends on.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SharedHeightKey {
    estimator_id: u64,
    minimum_y: i32,
    x: i32,
    z: i32,
}

#[derive(Clone, Copy)]
struct SharedHeight {
    key: SharedHeightKey,
    height: i32,
}

/// Direct-mapped estimates kept across chunks, since neighbours ask for the same columns.
struct SharedHeights(Box<[SharedHeight]>);

impl SharedHeights {
    fn new() -> Self {
        // Estimator ids start at 1, so 0 marks an empty slot.
        let empty = SharedHeight {
            key: SharedHeightKey {
                estimator_id: 0,
                minimum_y: 0,
                x: 0,
                z: 0,
            },
            height: 0,
        };
        Self(vec![empty; SHARED_SIDE * SHARED_SIDE].into_boxed_slice())
    }

    fn slot(key: &SharedHeightKey) -> usize {
        let column = |v: i32| biome_coords::from_block(v) as usize & (SHARED_SIDE - 1);
        column(key.x) * SHARED_SIDE + column(key.z)
    }

    fn get(&self, key: &SharedHeightKey) -> Option<i32> {
        let entry = &self.0[Self::slot(key)];
        (entry.key == *key).then_some(entry.height)
    }

    fn insert(&mut self, key: SharedHeightKey, height: i32) {
        self.0[Self::slot(&key)] = SharedHeight { key, height };
    }
}

thread_local! {
    static SHARED_HEIGHTS: RefCell<SharedHeights> = RefCell::new(SharedHeights::new());
}

impl<'a> SurfaceHeightEstimateSampler<'a> {
    pub fn estimate_height(&mut self, block_x: i32, block_z: i32) -> i32 {
        let biome_aligned_x = biome_coords::to_block(biome_coords::from_block(block_x));
        let biome_aligned_z = biome_coords::to_block(biome_coords::from_block(block_z));

        let packed_column = chunk_pos::packed(biome_aligned_x as u64, biome_aligned_z as u64);
        if let Some(&estimate) = self.cache.get(&packed_column) {
            return estimate;
        }

        let key = SharedHeightKey {
            estimator_id: self.base.id,
            minimum_y: self.minimum_y,
            x: biome_aligned_x,
            z: biome_aligned_z,
        };
        let shared = SHARED_HEIGHTS.with_borrow(|heights| heights.get(&key));
        let estimate = shared.unwrap_or_else(|| {
            let height = self.calculate_height_estimate(biome_aligned_x, biome_aligned_z);
            SHARED_HEIGHTS.with_borrow_mut(|heights| heights.insert(key, height));
            height
        });
        self.cache.insert(packed_column, estimate);
        estimate
    }

    fn calculate_height_estimate(&mut self, aligned_x: i32, aligned_z: i32) -> i32 {
        let pos = Vector3::new(aligned_x, 0, aligned_z);
        let base = self.base;
        let component_stack = self
            .component_stack
            .get_or_insert_with(|| Self::build_component_stack(base));

        // If the top-most component is FindTopSurface, we want to perform a precise search
        // rather than the coarse cell-stepping search it does internally.
        if let Some(ChunkNoiseFunctionComponent::Dependent(
            crate::generation::noise::router::proto_noise_router::DependentProtoNoiseFunctionComponent::FindTopSurface(fts),
        )) = component_stack.last()
        {
            let upper_bound_index = fts.upper_bound_index();
            let density_index = fts.density_index();
            let cell_height = fts.cell_height();
            let upper = ChunkNoiseFunctionComponent::sample_from_stack(
                &mut component_stack[..=upper_bound_index],
                &pos,
            );

            // First find the coarse cell that contains the surface
            let mut y = (upper / cell_height as f32).floor() as i32 * cell_height;
            while y >= self.minimum_y {
                let density = ChunkNoiseFunctionComponent::sample_from_stack(
                    &mut component_stack[..=density_index],
                    &Vector3::new(aligned_x, y, aligned_z),
                );
                if density > 0.0 {
                    return y;
                }
                y -= cell_height;
            }

            return self.minimum_y;
        }

        let surface_y = ChunkNoiseFunctionComponent::sample_from_stack(component_stack, &pos);
        surface_y.floor() as i32
    }

    #[must_use]
    pub fn generate(
        base: &'a ProtoSurfaceEstimator,
        build_options: &SurfaceHeightSamplerBuilderOptions,
    ) -> Self {
        Self::generate_with_cache(base, build_options, FxHashMap::default())
    }

    #[must_use]
    pub const fn generate_with_cache(
        base: &'a ProtoSurfaceEstimator,
        build_options: &SurfaceHeightSamplerBuilderOptions,
        cache: FxHashMap<u64, i32>,
    ) -> Self {
        Self {
            base,
            component_stack: None,

            maximum_y: build_options.maximum_y,
            minimum_y: build_options.minimum_y,
            y_level_step_count: build_options.y_level_step_count,

            cache,
        }
    }

    fn build_component_stack(
        base: &'a ProtoSurfaceEstimator,
    ) -> Box<[ChunkNoiseFunctionComponent<'a>]> {
        let mut component_stack =
            Vec::<ChunkNoiseFunctionComponent>::with_capacity(base.full_component_stack.len());
        for base_component in &base.full_component_stack {
            let chunk_component = match base_component {
                ProtoNoiseFunctionComponent::Dependent(dependent) => {
                    ChunkNoiseFunctionComponent::Dependent(dependent)
                }
                ProtoNoiseFunctionComponent::Independent(independent) => {
                    ChunkNoiseFunctionComponent::Independent(independent)
                }
                ProtoNoiseFunctionComponent::PassThrough(pass_through) => {
                    ChunkNoiseFunctionComponent::PassThrough(pass_through.clone())
                }
                ProtoNoiseFunctionComponent::Beardifier(_) => {
                    ChunkNoiseFunctionComponent::Independent(&BEARDIFIER_ZERO_CONSTANT)
                }
                ProtoNoiseFunctionComponent::Wrapper(wrapper) => {
                    //NOTE: Due to our previous invariant with the proto-function, it is guaranteed
                    // that the wrapped function is already on the stack
                    let min_value = component_stack[wrapper.input_index].min();
                    let max_value = component_stack[wrapper.input_index].max();

                    match wrapper.wrapper_type {
                        WrapperType::Cache => ChunkNoiseFunctionComponent::Chunk(
                            ChunkSpecificNoiseFunctionComponent::Cache(Cache::new(
                                wrapper.input_index,
                                min_value,
                                max_value,
                            )),
                        ),
                        WrapperType::Interpolated { .. } => {
                            ChunkNoiseFunctionComponent::PassThrough(PassThrough::new(
                                wrapper.input_index,
                                min_value,
                                max_value,
                            ))
                        }
                    }
                }
            };
            component_stack.push(chunk_component);
        }

        component_stack.into_boxed_slice()
    }

    #[must_use]
    pub fn into_cache(self) -> FxHashMap<u64, i32> {
        self.cache
    }
}

#[cfg(test)]
mod test {
    use pumpkin_data::noise_router::OVERWORLD_BASE_NOISE_ROUTER;

    use super::{SurfaceHeightEstimateSampler, SurfaceHeightSamplerBuilderOptions};
    use crate::generation::{
        GlobalRandomConfig,
        noise::router::proto_noise_router::{
            DependentProtoNoiseFunctionComponent, ProtoNoiseFunctionComponent, ProtoNoiseRouters,
        },
    };

    #[test]
    fn shared_heights_depend_on_the_minimum_y() {
        let config = GlobalRandomConfig::new(0, false);
        let mut routers = ProtoNoiseRouters::generate(&OVERWORLD_BASE_NOISE_ROUTER, &config);
        // The minimum only matters when the stack ends with the search itself.
        let stack = &mut routers.surface_estimator.full_component_stack;
        let mut components = std::mem::take(stack).into_vec();
        let search = components.iter().position(|component| {
            matches!(
                component,
                ProtoNoiseFunctionComponent::Dependent(
                    DependentProtoNoiseFunctionComponent::FindTopSurface(_)
                )
            )
        });
        components.truncate(search.unwrap() + 1);
        *stack = components.into_boxed_slice();

        let estimate = |minimum_y| {
            let options = SurfaceHeightSamplerBuilderOptions::new(minimum_y, 320, 48);
            SurfaceHeightEstimateSampler::generate(&routers.surface_estimator, &options)
                .estimate_height(0, 0)
        };
        let surface = estimate(-64);
        assert!(surface < 304);
        assert_eq!(estimate(304), 304);
        assert_eq!(estimate(-64), surface);
    }
}
