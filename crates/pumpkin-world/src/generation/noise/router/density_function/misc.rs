use std::sync::Arc;

use pumpkin_data::noise_router::{
    Axis, ClampedYGradientData, DistanceMetric, DistanceToPointData, GradientData, RangeChoiceData,
    Tiling,
};
use pumpkin_util::{
    math::{clamped_map, vector3::Vector3},
    noise::simplex::SimplexNoiseSampler,
    random::{RandomImpl, legacy_rand::LegacyRand},
};

use crate::generation::noise::router::{
    chunk_noise_router::{ChunkNoiseFunctionComponent, StaticChunkNoiseFunctionComponentImpl},
    density_volume::{DensityBuffer, DensityVolume},
};

use super::{NoiseFunctionComponentRange, StaticIndependentChunkNoiseFunctionComponentImpl};

pub struct EndIsland {
    sampler: Arc<SimplexNoiseSampler>,
}

impl EndIsland {
    pub fn new(seed: u64) -> Self {
        let mut rand = LegacyRand::from_seed(seed);
        rand.skip(17292);
        Self {
            sampler: Arc::new(SimplexNoiseSampler::new(&mut rand)),
        }
    }

    fn sample_2d(sampler: &SimplexNoiseSampler, x: i32, z: i32) -> f32 {
        let i = x / 2;
        let j = z / 2;
        let k = x % 2;
        let l = z % 2;

        let mut f = -100.0f32;

        for m in -12..=12 {
            for n in -12..=12 {
                let o = (i + m) as i64;
                let p = (j + n) as i64;

                if (o * o + p * p) > 4096 && (sampler.sample_2d(o as f64, p as f64) as f32) < -0.9 {
                    let island_size =
                        ((o as f32).abs() * 3439.0 + (p as f32).abs() * 147.0) % 13.0 + 9.0;
                    let xd = (k - m * 2) as f32;
                    let zd = (l - n * 2) as f32;
                    let new_doffs =
                        100.0 - (f64::from(xd * xd + zd * zd)).sqrt() as f32 * island_size;
                    let s = new_doffs.clamp(-100.0, 80.0);

                    f = f.max(s);
                }
            }
        }

        f
    }
}

// These values are hardcoded from java
impl NoiseFunctionComponentRange for EndIsland {
    #[inline]
    fn min(&self) -> f32 {
        -0.84375
    }

    #[inline]
    fn max(&self) -> f32 {
        0.5625
    }
}

impl StaticIndependentChunkNoiseFunctionComponentImpl for EndIsland {
    fn sample(&self, pos: &Vector3<i32>) -> f32 {
        (Self::sample_2d(&self.sampler, pos.x / 8, pos.z / 8) - 8.0) / 128.0
    }

    fn sample_volume(&self, buffer: &mut [f32], volume: &DensityVolume) {
        for z in 0..volume.size_z {
            let block_z = volume.block_z(z);
            for x in 0..volume.size_x {
                let value = self.sample(&Vector3::new(volume.block_x(x), 0, block_z));
                let index = volume.index_unchecked(x, 0, z);
                buffer[index..index + volume.size_y].fill(value);
            }
        }
    }
}

pub struct IntervalSelect {
    pub input_index: usize,
    pub thresholds: &'static [f32],
    pub functions_indices: &'static [usize],
    min_value: f32,
    max_value: f32,
}

impl IntervalSelect {
    pub const fn new(
        input_index: usize,
        thresholds: &'static [f32],
        functions_indices: &'static [usize],
        min_value: f32,
        max_value: f32,
    ) -> Self {
        Self {
            input_index,
            thresholds,
            functions_indices,
            min_value,
            max_value,
        }
    }
}

impl StaticChunkNoiseFunctionComponentImpl for IntervalSelect {
    fn sample(
        &self,
        component_stack: &mut [ChunkNoiseFunctionComponent],
        pos: &Vector3<i32>,
    ) -> f32 {
        let input_val = ChunkNoiseFunctionComponent::sample_from_stack(
            &mut component_stack[..=self.input_index],
            pos,
        );

        let mut selected_index = self.thresholds.len();
        for (i, &threshold) in self.thresholds.iter().enumerate() {
            if input_val < threshold {
                selected_index = i;
                break;
            }
        }

        let func_index = self.functions_indices[selected_index];
        ChunkNoiseFunctionComponent::sample_from_stack(&mut component_stack[..=func_index], pos)
    }

    fn sample_volume(
        &self,
        component_stack: &mut [ChunkNoiseFunctionComponent],
        buffer: &mut [f32],
        volume: &DensityVolume,
    ) {
        ChunkNoiseFunctionComponent::sample_volume_from_stack(
            &mut component_stack[..=self.input_index],
            buffer,
            volume,
        );
        let mut function_buffers = Vec::with_capacity(self.functions_indices.len());
        for &function_index in self.functions_indices {
            let mut function_buffer = DensityBuffer::acquire(volume);
            ChunkNoiseFunctionComponent::sample_volume_from_stack(
                &mut component_stack[..=function_index],
                &mut function_buffer,
                volume,
            );
            function_buffers.push(function_buffer);
        }
        for (index, value) in buffer.iter_mut().enumerate() {
            let mut selected_index = self.thresholds.len();
            for (i, &threshold) in self.thresholds.iter().enumerate() {
                if *value < threshold {
                    selected_index = i;
                    break;
                }
            }
            *value = function_buffers[selected_index][index];
        }
    }
}

impl NoiseFunctionComponentRange for IntervalSelect {
    #[inline]
    fn min(&self) -> f32 {
        self.min_value
    }

    #[inline]
    fn max(&self) -> f32 {
        self.max_value
    }
}

pub struct ClampedYGradient {
    data: &'static ClampedYGradientData,
}

impl ClampedYGradient {
    pub const fn new(data: &'static ClampedYGradientData) -> Self {
        Self { data }
    }
}

impl NoiseFunctionComponentRange for ClampedYGradient {
    #[inline]
    fn min(&self) -> f32 {
        self.data.from_value.min(self.data.to_value)
    }

    #[inline]
    fn max(&self) -> f32 {
        self.data.from_value.max(self.data.to_value)
    }
}

impl StaticIndependentChunkNoiseFunctionComponentImpl for ClampedYGradient {
    fn sample(&self, pos: &Vector3<i32>) -> f32 {
        clamped_map(
            pos.y as f32,
            self.data.from_y,
            self.data.to_y,
            self.data.from_value,
            self.data.to_value,
        )
    }

    fn sample_volume(&self, buffer: &mut [f32], volume: &DensityVolume) {
        for y in 0..volume.size_y {
            let value = clamped_map(
                volume.block_y(y) as f32,
                self.data.from_y,
                self.data.to_y,
                self.data.from_value,
                self.data.to_value,
            );
            for z in 0..volume.size_z {
                for x in 0..volume.size_x {
                    buffer[volume.index_unchecked(x, y, z)] = value;
                }
            }
        }
    }
}

pub struct Gradient {
    data: &'static GradientData,
}

impl Gradient {
    pub const fn new(data: &'static GradientData) -> Self {
        Self { data }
    }
}

impl NoiseFunctionComponentRange for Gradient {
    #[inline]
    fn min(&self) -> f32 {
        self.data.from_value.min(self.data.to_value)
    }

    #[inline]
    fn max(&self) -> f32 {
        self.data.from_value.max(self.data.to_value)
    }
}

impl Gradient {
    /// The values at both ends of a height range, or `None` if they don't bound it.
    pub(crate) fn y_bounds(&self, min_y: i32, max_y: i32) -> Option<[f32; 2]> {
        let monotonic =
            matches!(self.data.axis, Axis::Y) && matches!(self.data.tiling, Tiling::ClampToEdge);
        monotonic.then(|| [self.compute(min_y), self.compute(max_y)])
    }

    fn compute(&self, coordinate: i32) -> f32 {
        let coordinate_range = self.data.to_coordinate - self.data.from_coordinate;
        let coordinate_factor =
            (self.data.to_value - self.data.from_value) / (coordinate_range as f32);
        match self.data.tiling {
            Tiling::ClampToEdge => {
                let min_coordinate = self.data.from_coordinate.min(self.data.to_coordinate);
                let max_coordinate = self.data.from_coordinate.max(self.data.to_coordinate);
                let relative_coordinate =
                    coordinate.clamp(min_coordinate, max_coordinate) - self.data.from_coordinate;
                self.data.from_value + relative_coordinate as f32 * coordinate_factor
            }
            Tiling::Repeat => {
                let relative_coordinate = coordinate - self.data.from_coordinate;
                self.data.from_value
                    + relative_coordinate.rem_euclid(coordinate_range) as f32 * coordinate_factor
            }
            Tiling::MirroredRepeat => {
                let relative_coordinate = coordinate - self.data.from_coordinate;
                let tile_index = relative_coordinate.div_euclid(coordinate_range);
                let local_coordinate = relative_coordinate - tile_index * coordinate_range;
                if (tile_index & 1) == 0 {
                    self.data.from_value + local_coordinate as f32 * coordinate_factor
                } else {
                    self.data.from_value
                        + (coordinate_range - local_coordinate) as f32 * coordinate_factor
                }
            }
        }
    }
}

impl StaticIndependentChunkNoiseFunctionComponentImpl for Gradient {
    fn sample(&self, pos: &Vector3<i32>) -> f32 {
        self.compute(match self.data.axis {
            Axis::X => pos.x,
            Axis::Y => pos.y,
            Axis::Z => pos.z,
        })
    }

    fn sample_volume(&self, buffer: &mut [f32], volume: &DensityVolume) {
        match self.data.axis {
            Axis::X => {
                for x in 0..volume.size_x {
                    let value = self.compute(volume.block_x(x));
                    for z in 0..volume.size_z {
                        let index = volume.index_unchecked(x, 0, z);
                        buffer[index..index + volume.size_y].fill(value);
                    }
                }
            }
            Axis::Y => {
                for y in 0..volume.size_y {
                    let value = self.compute(volume.block_y(y));
                    for z in 0..volume.size_z {
                        for x in 0..volume.size_x {
                            buffer[volume.index_unchecked(x, y, z)] = value;
                        }
                    }
                }
            }
            Axis::Z => {
                let slab = volume.size_x * volume.size_y;
                for z in 0..volume.size_z {
                    let value = self.compute(volume.block_z(z));
                    let index = volume.index_unchecked(0, 0, z);
                    buffer[index..index + slab].fill(value);
                }
            }
        }
    }
}

pub struct DistanceToPoint {
    data: &'static DistanceToPointData,
}

impl DistanceToPoint {
    pub const fn new(data: &'static DistanceToPointData) -> Self {
        Self { data }
    }
}

impl NoiseFunctionComponentRange for DistanceToPoint {
    #[inline]
    fn min(&self) -> f32 {
        0.0
    }

    #[inline]
    fn max(&self) -> f32 {
        f32::INFINITY
    }
}

impl StaticIndependentChunkNoiseFunctionComponentImpl for DistanceToPoint {
    fn sample(&self, pos: &Vector3<i32>) -> f32 {
        let dx = (pos.x - self.data.point[0]) as f32;
        let dy = (pos.y - self.data.point[1]) as f32;
        let dz = (pos.z - self.data.point[2]) as f32;
        match self.data.metric {
            DistanceMetric::Euclidean => (dx * dx + dy * dy + dz * dz).sqrt(),
            DistanceMetric::EuclideanSquared => dx * dx + dy * dy + dz * dz,
            DistanceMetric::Manhattan => dx.abs() + dy.abs() + dz.abs(),
            DistanceMetric::Chebyshev => dx.abs().max(dy.abs()).max(dz.abs()),
        }
    }
}

pub struct Slice {
    pub(crate) input_index: usize,
    pub(crate) axis: Axis,
    pub(crate) coordinate: i32,
    min_value: f32,
    max_value: f32,
}

impl Slice {
    pub const fn new(
        input_index: usize,
        axis: Axis,
        coordinate: i32,
        min_value: f32,
        max_value: f32,
    ) -> Self {
        Self {
            input_index,
            axis,
            coordinate,
            min_value,
            max_value,
        }
    }
}

impl NoiseFunctionComponentRange for Slice {
    #[inline]
    fn min(&self) -> f32 {
        self.min_value
    }

    #[inline]
    fn max(&self) -> f32 {
        self.max_value
    }
}

impl StaticChunkNoiseFunctionComponentImpl for Slice {
    fn sample(
        &self,
        component_stack: &mut [ChunkNoiseFunctionComponent],
        pos: &Vector3<i32>,
    ) -> f32 {
        let slice_pos = match self.axis {
            Axis::X => Vector3::new(self.coordinate, pos.y, pos.z),
            Axis::Y => Vector3::new(pos.x, self.coordinate, pos.z),
            Axis::Z => Vector3::new(pos.x, pos.y, self.coordinate),
        };
        ChunkNoiseFunctionComponent::sample_from_stack(
            &mut component_stack[..=self.input_index],
            &slice_pos,
        )
    }

    fn sample_volume(
        &self,
        component_stack: &mut [ChunkNoiseFunctionComponent],
        buffer: &mut [f32],
        volume: &DensityVolume,
    ) {
        let (input_volume, is_single_slice) = match self.axis {
            Axis::X => (
                DensityVolume::new(
                    1,
                    volume.size_y,
                    volume.size_z,
                    self.coordinate,
                    volume.min_block_y,
                    volume.min_block_z,
                    1,
                    volume.step_block_y,
                    volume.step_block_z,
                ),
                volume.size_x == 1,
            ),
            Axis::Y => (
                DensityVolume::new(
                    volume.size_x,
                    1,
                    volume.size_z,
                    volume.min_block_x,
                    self.coordinate,
                    volume.min_block_z,
                    volume.step_block_x,
                    1,
                    volume.step_block_z,
                ),
                volume.size_y == 1,
            ),
            Axis::Z => (
                DensityVolume::new(
                    volume.size_x,
                    volume.size_y,
                    1,
                    volume.min_block_x,
                    volume.min_block_y,
                    self.coordinate,
                    volume.step_block_x,
                    volume.step_block_y,
                    1,
                ),
                volume.size_z == 1,
            ),
        };
        if is_single_slice {
            ChunkNoiseFunctionComponent::sample_volume_from_stack(
                &mut component_stack[..=self.input_index],
                buffer,
                &input_volume,
            );
            return;
        }
        let mut input = DensityBuffer::acquire(&input_volume);
        ChunkNoiseFunctionComponent::sample_volume_from_stack(
            &mut component_stack[..=self.input_index],
            &mut input,
            &input_volume,
        );
        match self.axis {
            Axis::X => {
                let mut index = 0;
                for z in 0..volume.size_z {
                    for _ in 0..volume.size_x {
                        for y in 0..volume.size_y {
                            buffer[index] = input[input_volume.index_unchecked(0, y, z)];
                            index += 1;
                        }
                    }
                }
            }
            Axis::Y => {
                for z in 0..volume.size_z {
                    for x in 0..volume.size_x {
                        let value = input[input_volume.index_unchecked(x, 0, z)];
                        let index = volume.index_unchecked(x, 0, z);
                        buffer[index..index + volume.size_y].fill(value);
                    }
                }
            }
            Axis::Z => {
                let slab = volume.size_x * volume.size_y;
                for z in 0..volume.size_z {
                    let index = volume.index_unchecked(0, 0, z);
                    buffer[index..index + slab].copy_from_slice(&input[..slab]);
                }
            }
        }
    }
}

pub struct RangeChoice {
    pub(crate) input_index: usize,
    pub(crate) when_in_index: usize,
    pub(crate) when_out_index: usize,
    pub(crate) data: &'static RangeChoiceData,
    min_value: f32,
    max_value: f32,
}

impl RangeChoice {
    pub const fn new(
        input_index: usize,
        when_in_index: usize,
        when_out_index: usize,
        min_value: f32,
        max_value: f32,
        data: &'static RangeChoiceData,
    ) -> Self {
        Self {
            input_index,
            when_in_index,
            when_out_index,
            data,
            min_value,
            max_value,
        }
    }
}

impl NoiseFunctionComponentRange for RangeChoice {
    #[inline]
    fn min(&self) -> f32 {
        self.min_value
    }

    #[inline]
    fn max(&self) -> f32 {
        self.max_value
    }
}

impl StaticChunkNoiseFunctionComponentImpl for RangeChoice {
    fn sample(
        &self,
        component_stack: &mut [ChunkNoiseFunctionComponent],
        pos: &Vector3<i32>,
    ) -> f32 {
        let input_sample = ChunkNoiseFunctionComponent::sample_from_stack(
            &mut component_stack[..=self.input_index],
            pos,
        );

        if self.data.min_inclusive <= input_sample && input_sample < self.data.max_exclusive {
            ChunkNoiseFunctionComponent::sample_from_stack(
                &mut component_stack[..=self.when_in_index],
                pos,
            )
        } else {
            ChunkNoiseFunctionComponent::sample_from_stack(
                &mut component_stack[..=self.when_out_index],
                pos,
            )
        }
    }

    fn sample_volume(
        &self,
        component_stack: &mut [ChunkNoiseFunctionComponent],
        buffer: &mut [f32],
        volume: &DensityVolume,
    ) {
        ChunkNoiseFunctionComponent::sample_volume_from_stack(
            &mut component_stack[..=self.input_index],
            buffer,
            volume,
        );
        let min_inc = self.data.min_inclusive;
        let max_exc = self.data.max_exclusive;
        let mut any_in = false;
        let mut any_out = false;
        for &v in buffer.iter() {
            if min_inc <= v && v < max_exc {
                any_in = true;
            } else {
                any_out = true;
            }
            if any_in && any_out {
                break;
            }
        }
        if !any_out {
            ChunkNoiseFunctionComponent::sample_volume_from_stack(
                &mut component_stack[..=self.when_in_index],
                buffer,
                volume,
            );
            return;
        }
        if !any_in {
            ChunkNoiseFunctionComponent::sample_volume_from_stack(
                &mut component_stack[..=self.when_out_index],
                buffer,
                volume,
            );
            return;
        }
        let mut when_in = DensityBuffer::acquire(volume);
        ChunkNoiseFunctionComponent::sample_volume_from_stack(
            &mut component_stack[..=self.when_in_index],
            &mut when_in,
            volume,
        );
        let mut when_out = DensityBuffer::acquire(volume);
        ChunkNoiseFunctionComponent::sample_volume_from_stack(
            &mut component_stack[..=self.when_out_index],
            &mut when_out,
            volume,
        );
        for ((value, &when_in), &when_out) in
            buffer.iter_mut().zip(when_in.iter()).zip(when_out.iter())
        {
            let input = *value;
            *value = if min_inc <= input && input < max_exc {
                when_in
            } else {
                when_out
            };
        }
    }
}
