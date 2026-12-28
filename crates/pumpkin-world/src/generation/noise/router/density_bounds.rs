use pumpkin_data::noise_router::{
    Axis, BinaryOperation, LinearOperation, UnaryData, UnaryOperation,
};
use pumpkin_util::math::lerp;

use super::{
    chunk_density_function::ChunkSpecificNoiseFunctionComponent,
    chunk_noise_router::ChunkNoiseFunctionComponent,
    density_function::NoiseFunctionComponentRange,
    density_volume::{DensityBuffer, DensityVolume},
    proto_noise_router::{
        DependentProtoNoiseFunctionComponent, IndependentProtoNoiseFunctionComponent,
    },
};

/// The values a density function can take over a volume.
#[derive(Clone, Copy, Debug)]
pub(super) struct DensityBounds {
    pub min: f32,
    pub max: f32,
}

impl DensityBounds {
    const UNKNOWN: Self = Self {
        min: f32::NEG_INFINITY,
        max: f32::INFINITY,
    };

    const fn new(min: f32, max: f32) -> Self {
        Self {
            min: if min.is_nan() { f32::NEG_INFINITY } else { min },
            max: if max.is_nan() { f32::INFINITY } else { max },
        }
    }

    fn of_values(values: &[f32]) -> Self {
        // `f32::min` would silently drop a NaN.
        if values.iter().any(|value| value.is_nan()) {
            return Self::UNKNOWN;
        }
        Self {
            min: values.iter().copied().fold(f32::INFINITY, f32::min),
            max: values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        }
    }

    /// Whether the values may include NaN, which a clamp lets through.
    const fn is_unbounded(self) -> bool {
        !self.min.is_finite() || !self.max.is_finite()
    }

    const fn magnitude(self) -> f32 {
        self.min.abs().max(self.max.abs())
    }

    const fn union(self, other: Self) -> Self {
        Self::new(self.min.min(other.min), self.max.max(other.max))
    }

    /// Covers the rounding of a computation on values up to `magnitude`.
    fn widened(self, magnitude: f32) -> Self {
        let margin = magnitude.mul_add(1e-5, 1e-6);
        Self::new(self.min - margin, self.max + margin)
    }
}

/// Bounds the top component of the stack over `volume`.
///
/// Only functions that don't change with height are sampled.
pub(super) fn bounds_from_stack(
    stack: &mut [ChunkNoiseFunctionComponent],
    volume: &DensityVolume,
) -> DensityBounds {
    let Some((top, stack)) = stack.split_last_mut() else {
        return DensityBounds::UNKNOWN;
    };
    match top {
        ChunkNoiseFunctionComponent::Independent(component) => {
            independent_bounds(component, volume)
        }
        ChunkNoiseFunctionComponent::Dependent(component) => {
            dependent_bounds(component, stack, volume)
        }
        ChunkNoiseFunctionComponent::Chunk(component) => match component {
            ChunkSpecificNoiseFunctionComponent::Cache(cache) => {
                bounds_from_stack(&mut stack[..=cache.input_index], volume)
            }
            ChunkSpecificNoiseFunctionComponent::Interpolated(interpolated) => {
                let corners = interpolated.corner_volume(volume);
                let bounds = bounds_from_stack(&mut stack[..=interpolated.input_index], &corners);
                bounds.widened(bounds.magnitude())
            }
            ChunkSpecificNoiseFunctionComponent::Beardifier(beardifier) => {
                if beardifier.affects(volume) {
                    DensityBounds::UNKNOWN
                } else {
                    DensityBounds::new(0.0, 0.0)
                }
            }
        },
        ChunkNoiseFunctionComponent::PassThrough(pass_through) => {
            bounds_from_stack(&mut stack[..=pass_through.input_index()], volume)
        }
    }
}

fn independent_bounds(
    component: &IndependentProtoNoiseFunctionComponent,
    volume: &DensityVolume,
) -> DensityBounds {
    match component {
        IndependentProtoNoiseFunctionComponent::Constant(_) => {
            DensityBounds::new(component.min(), component.max())
        }
        IndependentProtoNoiseFunctionComponent::InterpolatedNoise(_) => {
            let bounds = DensityBounds::new(component.min(), component.max());
            bounds.widened(bounds.magnitude())
        }
        // Its declared range is a number of deviations, which it can exceed.
        IndependentProtoNoiseFunctionComponent::Noise(noise) => {
            let peak = noise.peak();
            DensityBounds::new(-peak, peak).widened(peak)
        }
        IndependentProtoNoiseFunctionComponent::Gradient(gradient) => gradient
            .y_bounds(volume.min_block_y, volume.max_block_y())
            .map_or(DensityBounds::UNKNOWN, |ends| {
                DensityBounds::of_values(&ends)
            }),
        _ => DensityBounds::UNKNOWN,
    }
}

fn unary_bounds(data: &UnaryData, a: DensityBounds) -> DensityBounds {
    let low = data.apply_density(a.min);
    let high = data.apply_density(a.max);
    let bounds = match data.operation {
        UnaryOperation::Abs | UnaryOperation::Square => {
            let nearest = if a.min <= 0.0 && a.max >= 0.0 {
                0.0
            } else {
                low.min(high)
            };
            DensityBounds::new(nearest, low.max(high))
        }
        UnaryOperation::Squeeze if a.is_unbounded() => return DensityBounds::UNKNOWN,
        UnaryOperation::HalfNegative
        | UnaryOperation::QuarterNegative
        | UnaryOperation::Squeeze
        | UnaryOperation::Cube => DensityBounds::new(low, high),
        _ => return DensityBounds::UNKNOWN,
    };
    bounds.widened(bounds.magnitude())
}

fn dependent_bounds(
    component: &DependentProtoNoiseFunctionComponent,
    stack: &mut [ChunkNoiseFunctionComponent],
    volume: &DensityVolume,
) -> DensityBounds {
    let mut input = |index: usize| bounds_from_stack(&mut stack[..=index], volume);
    match component {
        DependentProtoNoiseFunctionComponent::Linear(linear) => {
            let a = input(linear.input_index);
            let (low, high) = match linear.data.operation {
                LinearOperation::Mul if linear.data.argument < 0.0 => (a.max, a.min),
                _ => (a.min, a.max),
            };
            DensityBounds::new(
                linear.data.apply_density(low),
                linear.data.apply_density(high),
            )
        }
        DependentProtoNoiseFunctionComponent::Unary(unary) => {
            unary_bounds(unary.data, input(unary.input_index))
        }
        DependentProtoNoiseFunctionComponent::Clamp(clamp) => {
            let a = input(clamp.input_index);
            if a.is_unbounded() {
                return DensityBounds::UNKNOWN;
            }
            DensityBounds::new(
                clamp.data.apply_density(a.min),
                clamp.data.apply_density(a.max),
            )
        }
        DependentProtoNoiseFunctionComponent::Binary(binary) => {
            let a = input(binary.input1_index);
            let b = input(binary.input2_index);
            match binary.data.operation {
                BinaryOperation::Add => DensityBounds::new(a.min + b.min, a.max + b.max),
                BinaryOperation::Sub => DensityBounds::new(a.min - b.max, a.max - b.min),
                BinaryOperation::Mul => DensityBounds::of_values(&[
                    a.min * b.min,
                    a.min * b.max,
                    a.max * b.min,
                    a.max * b.max,
                ]),
                BinaryOperation::Min => DensityBounds::new(a.min.min(b.min), a.max.min(b.max)),
                BinaryOperation::Max => DensityBounds::new(a.min.max(b.min), a.max.max(b.max)),
                BinaryOperation::Div | BinaryOperation::Pow => DensityBounds::UNKNOWN,
            }
        }
        DependentProtoNoiseFunctionComponent::Lerp(function) => {
            let alpha = input(function.alpha_index);
            if alpha.min < 0.0 {
                return DensityBounds::UNKNOWN;
            }
            let first = input(function.first_index);
            let second = input(function.second_index);
            // Linear in each argument, so the extremes are at the ends of all of them.
            let ends = |second: f32| {
                DensityBounds::of_values(&[
                    lerp(alpha.min, first.min, second),
                    lerp(alpha.min, first.max, second),
                    lerp(alpha.max, first.min, second),
                    lerp(alpha.max, first.max, second),
                ])
            };
            DensityBounds::new(ends(second.min).min, ends(second.max).max)
                .widened(first.magnitude().max(second.magnitude()) * alpha.max.max(1.0))
        }
        DependentProtoNoiseFunctionComponent::IntervalSelect(select) => select
            .functions_indices
            .iter()
            .map(|&index| input(index))
            .reduce(DensityBounds::union)
            .unwrap_or(DensityBounds::UNKNOWN),
        DependentProtoNoiseFunctionComponent::RangeChoice(choice) => {
            let selector = input(choice.input_index);
            let (from, to) = (choice.data.min_inclusive, choice.data.max_exclusive);
            if from <= selector.min && selector.max < to {
                input(choice.when_in_index)
            } else if selector.max < from || to <= selector.min {
                input(choice.when_out_index)
            } else {
                input(choice.when_in_index).union(input(choice.when_out_index))
            }
        }
        DependentProtoNoiseFunctionComponent::Slice(slice) if matches!(slice.axis, Axis::Y) => {
            let flat = DensityVolume {
                size_y: 1,
                min_block_y: slice.coordinate,
                step_block_y: 1,
                ..*volume
            };
            let mut values = DensityBuffer::acquire(&flat);
            ChunkNoiseFunctionComponent::sample_volume_from_stack(
                &mut stack[..=slice.input_index],
                &mut values,
                &flat,
            );
            DensityBounds::of_values(&values)
        }
        _ => DensityBounds::UNKNOWN,
    }
}

#[cfg(test)]
mod test {
    use pumpkin_data::{
        noise_router::{
            AMPLIFIED_BASE_NOISE_ROUTER, BaseNoiseRouters, ClampData, END_BASE_NOISE_ROUTER,
            LARGE_BIOMES_BASE_NOISE_ROUTER, NETHER_BASE_NOISE_ROUTER, OVERWORLD_BASE_NOISE_ROUTER,
            UnaryData, UnaryOperation,
        },
        structures::TerrainAdaptation,
    };
    use pumpkin_util::math::block_box::BlockBox;

    use crate::generation::{
        GlobalRandomConfig,
        noise::router::{
            chunk_density_function::ChunkNoiseFunctionBuilderOptions,
            chunk_noise_router::{ChunkNoiseFunctionComponent, ChunkNoiseRouter},
            density_function::{
                beardifier::{BeardifierJunction, BeardifierStructure},
                math::{Clamp, Constant, Unary},
            },
            density_volume::{DensityBuffer, DensityVolume},
            proto_noise_router::{
                DependentProtoNoiseFunctionComponent, IndependentProtoNoiseFunctionComponent,
                ProtoNoiseRouters,
            },
        },
    };

    use super::bounds_from_stack;

    /// A structure in the sky, on the side of the chunk.
    fn structure_at(x: i32, y: i32, z: i32) -> ChunkNoiseFunctionBuilderOptions {
        let bounding_box = BlockBox::new(x - 8, y, z - 8, x + 4, y + 10, z + 4);
        let structure = BeardifierStructure {
            bounding_box,
            terrain_adaptation: TerrainAdaptation::BeardBox,
            ground_level_delta: 1,
        };
        let junction = BeardifierJunction {
            x: x + 2,
            ground_y: y,
            z: z + 2,
        };
        let affected_box = bounding_box.expand(24, 24, 24);
        ChunkNoiseFunctionBuilderOptions::new(vec![structure], vec![junction], Some(affected_box))
    }

    /// Checks the bounds of the top of some chunks from several heights, and returns how many were
    /// proven open.
    fn check_router(base: &BaseNoiseRouters, legacy: bool, min_y: i32, height: usize) -> usize {
        let mut proven_open = 0;
        for seed in 0..3 {
            let config = GlobalRandomConfig::new(seed, legacy);
            let routers = ProtoNoiseRouters::generate(base, &config);
            for chunk in 0..12 {
                let (x, z) = (chunk * 1616 - 8000, chunk * -2384 + 8000);
                let options = if chunk % 2 == 0 {
                    ChunkNoiseFunctionBuilderOptions::new(vec![], vec![], None)
                } else {
                    structure_at(x, min_y + height as i32 - 60, z)
                };
                let mut router = ChunkNoiseRouter::generate(&routers.noise, &options);
                let full = DensityVolume::with_block_step(16, height, 16, x, min_y, z);
                let mut densities = DensityBuffer::acquire(&full);
                router.final_density_volume(&mut densities, &full);
                for bottom in (0..height).step_by(29) {
                    let sky = DensityVolume {
                        min_block_y: min_y + bottom as i32,
                        size_y: height - bottom,
                        ..full
                    };
                    let bounds = router.final_density_bounds(&sky);
                    for column in densities.chunks_exact(height) {
                        for &density in &column[bottom..] {
                            assert!(
                                bounds.min <= density && density <= bounds.max,
                                "{density} is outside {bounds:?} in {sky:?}"
                            );
                        }
                    }
                    proven_open += usize::from(bounds.max < 0.0);
                }
            }
        }
        proven_open
    }

    #[test]
    fn bounds_contain_every_density() {
        assert!(check_router(&OVERWORLD_BASE_NOISE_ROUTER, false, -64, 384) > 50);
        check_router(&AMPLIFIED_BASE_NOISE_ROUTER, false, -64, 384);
        check_router(&LARGE_BIOMES_BASE_NOISE_ROUTER, false, -64, 384);
        check_router(&NETHER_BASE_NOISE_ROUTER, true, 0, 128);
        check_router(&END_BASE_NOISE_ROUTER, true, 0, 128);
    }

    #[test]
    fn clamping_keeps_nan_unknown() {
        static SQRT: UnaryData = UnaryData {
            operation: UnaryOperation::Sqrt,
        };
        static SQUEEZE: UnaryData = UnaryData {
            operation: UnaryOperation::Squeeze,
        };
        static CLAMP: ClampData = ClampData {
            min_value: -2.0,
            max_value: -1.0,
        };
        let negative = IndependentProtoNoiseFunctionComponent::Constant(Constant::new(-1.0));
        let sqrt = DependentProtoNoiseFunctionComponent::Unary(Unary::new(0, -1.0, 1.0, &SQRT));
        let volume = DensityVolume::with_block_step(1, 1, 1, 0, 0, 0);
        for clamping in [
            DependentProtoNoiseFunctionComponent::Clamp(Clamp::new(1, &CLAMP)),
            DependentProtoNoiseFunctionComponent::Unary(Unary::new(1, -1.0, 1.0, &SQUEEZE)),
        ] {
            let mut stack = [
                ChunkNoiseFunctionComponent::Independent(&negative),
                ChunkNoiseFunctionComponent::Dependent(&sqrt),
                ChunkNoiseFunctionComponent::Dependent(&clamping),
            ];
            let mut density = [0.0];
            ChunkNoiseFunctionComponent::sample_volume_from_stack(
                &mut stack,
                &mut density,
                &volume,
            );
            assert!(density[0].is_nan());
            assert!(bounds_from_stack(&mut stack, &volume).is_unbounded());
        }
    }
}
