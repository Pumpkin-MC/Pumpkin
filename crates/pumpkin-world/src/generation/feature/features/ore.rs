use core::f32;

use pumpkin_data::{BlockDirection, BlockState, BlockStateId};
use pumpkin_util::{
    math::{lerp, position::BlockPos},
    random::{RandomGenerator, RandomImpl},
};

use crate::generation::proto_chunk::GenerationCache;
use crate::{generation::rule::RuleTest, world::WorldPortalExt};

pub struct OreFeature {
    pub size: i32,
    pub discard_chance_on_air_exposure: f32,
    pub targets: Vec<OreTarget>,
}

pub struct OreTarget {
    pub target: RuleTest,
    pub state: &'static BlockState,
}

impl OreFeature {
    #[expect(clippy::too_many_arguments)]
    pub fn generate<T: GenerationCache>(
        &self,
        chunk: &mut T,
        _block_registry: &dyn WorldPortalExt,
        _min_y: i32,
        _height: u16,
        _feature: pumpkin_data::placed_feature::PlacedFeature, // This placed feature
        random: &mut RandomGenerator,
        pos: BlockPos,
    ) -> bool {
        let f = random.next_f32() * f32::consts::PI;
        let g = self.size as f32 / 8.0f32;
        let i = f32::midpoint(self.size as f32 / 16.0f32 * 2.0, 1.0).ceil() as i32;

        let d = pos.0.x as f64 + (f as f64).sin() * g as f64;
        let e = pos.0.x as f64 - (f as f64).sin() * g as f64;
        let h = pos.0.z as f64 + (f as f64).cos() * g as f64;
        let j = pos.0.z as f64 - (f as f64).cos() * g as f64;

        let l = pos.0.y as f64 + random.next_bounded_i32(3) as f64 - 2.0;
        let m = pos.0.y as f64 + random.next_bounded_i32(3) as f64 - 2.0;

        let x_start = pos.0.x - g.ceil() as i32 - i;
        let y_start = pos.0.y - 2 - i;
        let z_start = pos.0.z - g.ceil() as i32 - i;
        let size_xz = 2 * (g.ceil() as i32 + i);

        for x_probe in x_start..x_start + size_xz {
            for z_probe in z_start..z_start + size_xz {
                if chunk.ocean_floor_wg_height_exclusive(x_probe, z_probe) >= y_start {
                    return self.generate_vein_part(
                        chunk, random, d, e, h, j, l, m, x_start, z_start, size_xz,
                    );
                }
            }
        }
        false
    }

    #[expect(clippy::too_many_arguments)]
    #[expect(clippy::too_many_lines)]
    fn generate_vein_part<T: GenerationCache>(
        &self,
        chunk: &mut T,
        random: &mut RandomGenerator,
        start_x: f64,
        end_x: f64,
        start_z: f64,
        end_z: f64,
        start_y: f64,
        end_y: f64,
        x_start: i32,
        z_start: i32,
        size_xz: i32,
    ) -> bool {
        const STRIDE: usize = 4;
        const X_INDEX: usize = 0;
        const Y_INDEX: usize = 1;
        const Z_INDEX: usize = 2;
        const RADIUS_INDEX: usize = 3;

        let size = self.size as usize;
        let mut data = vec![0.0f64; size * STRIDE];
        let mut max_radius = 0.0f64;
        for i in 0..size {
            let step = i as f32 / self.size as f32;
            let ss = random.next_f64() * f64::from(self.size) / 16.0;
            let r = f64::midpoint(
                f64::from(pumpkin_util::math::sin(f32::consts::PI * step) + 1.0) * ss,
                1.0,
            );
            data[i * STRIDE + X_INDEX] = lerp(f64::from(step), start_x, end_x);
            data[i * STRIDE + Y_INDEX] = lerp(f64::from(step), start_y, end_y);
            data[i * STRIDE + Z_INDEX] = lerp(f64::from(step), start_z, end_z);
            data[i * STRIDE + RADIUS_INDEX] = r;
            max_radius = max_radius.max(r);
        }

        let (dx, dy, dz) = (end_x - start_x, end_y - start_y, end_z - start_z);
        let step_dist = (dx * dx + dy * dy + dz * dz).sqrt() / f64::from(self.size);
        for i in 0..size.saturating_sub(1) {
            let radius = data[i * STRIDE + RADIUS_INDEX];
            if radius <= 0.0 {
                continue;
            }
            for j in i + 1..size {
                let other_radius = data[j * STRIDE + RADIUS_INDEX];
                if other_radius <= 0.0 {
                    continue;
                }
                let dist = (j - i) as f64 * step_dist;
                let dr = radius - other_radius;
                if dr * dr > dist * dist {
                    if dr <= 0.0 {
                        data[i * STRIDE + RADIUS_INDEX] = -1.0;
                        break;
                    }
                    data[j * STRIDE + RADIUS_INDEX] = -1.0;
                }
                if dist > max_radius {
                    break;
                }
            }
        }

        let lowest_allowed_y = i32::from(chunk.bottom_y());
        let highest_allowed_y = lowest_allowed_y + i32::from(chunk.height()) - 1;
        let grid_max_x = x_start + size_xz - 1;
        let grid_max_z = z_start + size_xz - 1;
        let columns = (size_xz * size_xz) as usize;
        let mut column_min_y = vec![i32::MAX; columns];
        let mut column_max_y = vec![i32::MIN; columns];
        let mut touched_min_x = size_xz;
        let mut touched_max_x = -1;
        let mut touched_min_z = size_xz;
        let mut touched_max_z = -1;

        for i in 0..size {
            let r = data[i * STRIDE + RADIUS_INDEX];
            if r < 0.0 {
                continue;
            }
            let r_sq = r * r;
            let xx = data[i * STRIDE + X_INDEX];
            let yy = data[i * STRIDE + Y_INDEX];
            let zz = data[i * STRIDE + Z_INDEX];
            let x_min = ((xx - r).floor() as i32).max(x_start);
            let z_min = ((zz - r).floor() as i32).max(z_start);
            let x_max = ((xx + r).floor() as i32).clamp(x_min, grid_max_x);
            let z_max = ((zz + r).floor() as i32).clamp(z_min, grid_max_z);
            touched_min_x = touched_min_x.min(x_min - x_start);
            touched_max_x = touched_max_x.max(x_max - x_start);
            touched_min_z = touched_min_z.min(z_min - z_start);
            touched_max_z = touched_max_z.max(z_max - z_start);

            for x in x_min..=x_max {
                let dx = f64::from(x) + 0.5 - xx;
                let remaining_after_x = r_sq - dx * dx;
                if remaining_after_x <= 0.0 {
                    continue;
                }
                let row_offset = (x - x_start) * size_xz - z_start;
                for z in z_min..=z_max {
                    let dz = f64::from(z) + 0.5 - zz;
                    let remaining = remaining_after_x - dz * dz;
                    if remaining <= 0.0 {
                        continue;
                    }
                    let half_span = remaining.sqrt();
                    let y_low = ((yy - 0.5 - half_span).floor() as i32 + 1).max(lowest_allowed_y);
                    let y_high = ((yy - 0.5 + half_span).ceil() as i32 - 1).min(highest_allowed_y);
                    if y_low <= y_high {
                        let index = (row_offset + z) as usize;
                        column_min_y[index] = column_min_y[index].min(y_low);
                        column_max_y[index] = column_max_y[index].max(y_high);
                    }
                }
            }
        }

        let mut placed = 0;
        for grid_x in touched_min_x..=touched_max_x {
            let x = x_start + grid_x;
            let row_offset = grid_x * size_xz;
            for grid_z in touched_min_z..=touched_max_z {
                let index = (row_offset + grid_z) as usize;
                let y_min = column_min_y[index];
                if y_min == i32::MAX {
                    continue;
                }
                let z = z_start + grid_z;
                for y in y_min..=column_max_y[index] {
                    let ore_pos = BlockPos::new(x, y, z);
                    let block_state = GenerationCache::get_block_state(chunk, &ore_pos.0);
                    if let Some(target) =
                        Self::matching_target(&self.targets, block_state, random, y)
                        && Self::check_air_exposure(
                            self.discard_chance_on_air_exposure,
                            chunk,
                            random,
                            &ore_pos,
                        )
                    {
                        chunk.set_block_state(&ore_pos.0, target.state);
                        placed += 1;
                    }
                }
            }
        }
        placed > 0
    }

    pub fn matching_target<'t>(
        targets: &'t [OreTarget],
        state: BlockStateId,
        random: &mut RandomGenerator,
        y: i32,
    ) -> Option<&'t OreTarget> {
        targets
            .iter()
            .find(|target| target.target.test(state, y, random))
    }

    pub fn check_air_exposure<T: GenerationCache>(
        discard_chance: f32,
        chunk: &T,
        random: &mut RandomGenerator,
        pos: &BlockPos,
    ) -> bool {
        Self::should_not_discard(random, discard_chance) || !Self::is_exposed_to_air(chunk, pos)
    }

    pub fn should_not_discard(random: &mut RandomGenerator, chance: f32) -> bool {
        if chance <= 0.0f32 {
            return true;
        }
        if chance >= 1.0f32 {
            return false;
        }
        random.next_f32() >= chance
    }

    pub fn is_exposed_to_air<T: GenerationCache>(chunk: &T, pos: &BlockPos) -> bool {
        for dir in BlockDirection::all() {
            if GenerationCache::get_block_state(chunk, &pos.offset(dir.to_offset()).0)
                .to_state()
                .is_air()
            {
                return true;
            }
        }
        false
    }
}
