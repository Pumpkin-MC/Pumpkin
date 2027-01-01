//! Sky light for the worldgen pass: open sky above the surface, the descent below it, and
//! the shadowed cells the flood starts from.

use super::SkyLightPropagator;
use crate::ProtoChunk;
use crate::chunk::ChunkHeightmapType;
use crate::chunk::format::LightContainer;
use crate::chunk::io::Dirtiable;
use crate::chunk_system::Chunk;
use crate::chunk_system::generation_cache::Cache;
use crate::generation::height_limit::HeightLimitView;
use crate::generation::proto_chunk::GenerationCache;
use crate::lighting::occlusion;
use crate::lighting::{opacity_of, sky_descended};
use pumpkin_data::{BlockDirection, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

/// Uniform 15 above the highest surface. Section-granular.
#[derive(Clone, Copy)]
struct SkyFill {
    open_sky_start: usize,
}

impl SkyFill {
    /// `tops`: `WorldSurface` of this chunk's 16x16. Fill starts one section above the surface section.
    fn from_surface(tops: impl IntoIterator<Item = i32>, bottom_y: i32, sections: usize) -> Self {
        let highest = tops.into_iter().max().unwrap_or(bottom_y);
        let top_section = ((highest + 1 - bottom_y).max(0) as usize) >> 4;
        Self {
            open_sky_start: (top_section + 1).min(sections),
        }
    }

    const fn fill_end(self) -> usize {
        self.open_sky_start
    }

    fn mark(self, sky_light: &mut [LightContainer]) {
        for container in &mut sky_light[self.open_sky_start..] {
            *container = LightContainer::Empty(15);
        }
    }
}

fn fill_sky_above(
    sky: &mut [LightContainer],
    local_x: usize,
    local_z: usize,
    from_rel_y: usize,
    until_section: usize,
) {
    let top_sec = from_rel_y >> 4;
    if top_sec >= sky.len() {
        return;
    }
    let fill_end = until_section.min(sky.len());
    sky[top_sec].set_column_y_range(local_x, local_z, from_rel_y & 15, 16, 15);
    for section in &mut sky[top_sec + 1..fill_end] {
        section.set_column_y_range(local_x, local_z, 0, 16, 15);
    }
}

/// First air above the top non-air. Proto already stores that; level `WorldSurface` is inclusive.
fn exclusive_column_top(cache: &Cache, x: i32, z: i32) -> i32 {
    let rel_x = (x >> 4) - cache.x;
    let rel_z = (z >> 4) - cache.z;
    if rel_x < 0 || rel_z < 0 || rel_x >= cache.size || rel_z >= cache.size {
        return cache.bottom_y() as i32;
    }
    let idx = (rel_x * cache.size + rel_z) as usize;
    match &cache.chunks[idx] {
        Chunk::Proto(c) => c.top_block_height_exclusive(x, z),
        Chunk::Level(c) => {
            let min_y = c.section.min_y;
            c.heightmap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(ChunkHeightmapType::WorldSurface, x, z, min_y)
                + 1
        }
    }
}

fn raise_sky_above(
    sky: &mut [LightContainer],
    local_x: usize,
    local_z: usize,
    from_rel_y: usize,
    until_section: usize,
) -> bool {
    let top_sec = from_rel_y >> 4;
    if top_sec >= sky.len() {
        return false;
    }
    let fill_end = until_section.min(sky.len());
    let mut changed = false;
    for (offset, section) in sky[top_sec..fill_end].iter_mut().enumerate() {
        let y_start = if offset == 0 { from_rel_y & 15 } else { 0 };
        if section.uniform_level() == Some(15) {
            continue;
        }
        for ly in y_start..16 {
            if section.get(local_x, ly, local_z) < 15 {
                section.set(local_x, ly, local_z, 15);
                changed = true;
            }
        }
    }
    changed
}

fn raise_descend_sky_column(
    sky: &mut [LightContainer],
    local_x: usize,
    local_z: usize,
    bottom_y: i32,
    top_y: i32,
    mut state_at: impl FnMut(i32) -> BlockStateId,
) -> bool {
    let mut light = 15u8;
    let mut above = BlockStateId::AIR;
    let mut changed = false;
    for y in (bottom_y..=top_y).rev() {
        let state_id = state_at(y);
        light = if occlusion::shape_occludes(above, state_id, BlockDirection::Down) {
            0
        } else {
            sky_descended(light, opacity_of(state_id))
        };
        above = state_id;
        if light == 0 {
            break;
        }
        let rel = (y - bottom_y) as usize;
        if let Some(section) = sky.get_mut(rel >> 4) {
            let ly = (y & 15) as usize;
            if light > section.get(local_x, ly, local_z) {
                section.set(local_x, ly, local_z, light);
                changed = true;
            }
        }
    }
    changed
}

fn descend_sky_column(
    sky: &mut [LightContainer],
    local_x: usize,
    local_z: usize,
    bottom_y: i32,
    top_y: i32,
    mut state_at: impl FnMut(i32) -> BlockStateId,
) {
    let mut light = 15u8;
    let mut above = BlockStateId::AIR;
    for y in (bottom_y..=top_y).rev() {
        let state_id = state_at(y);
        light = if occlusion::shape_occludes(above, state_id, BlockDirection::Down) {
            0
        } else {
            sky_descended(light, opacity_of(state_id))
        };
        above = state_id;
        let rel = (y - bottom_y) as usize;
        if let Some(section) = sky.get_mut(rel >> 4) {
            section.set(local_x, (y & 15) as usize, local_z, light);
        }
        if light == 0 {
            break;
        }
    }
}

impl SkyLightPropagator {
    pub fn convert_light(&mut self, cache: &mut Cache) {
        self.clear();

        let center_x = cache.x + (cache.size / 2);
        let center_z = cache.z + (cache.size / 2);
        let start_x = center_x * 16 - 1;
        let start_z = center_z * 16 - 1;
        let end_x = start_x + 18;
        let end_z = start_z + 18;

        let bottom_y = cache.bottom_y() as i32;

        let mut surface_heights = [0i32; 18 * 18];
        for z in start_z..end_z {
            let lz = (z - start_z) as usize;
            for x in start_x..end_x {
                let lx = (x - start_x) as usize;
                surface_heights[lx * 18 + lz] = exclusive_column_top(cache, x, z);
            }
        }

        // The centre chunk sits at rim offsets 1..17, so its own columns are already in the table.
        let center_idx = ((cache.size / 2) * cache.size + (cache.size / 2)) as usize;
        let center_tops = || {
            (1..17)
                .flat_map(|lx: usize| (1..17).map(move |lz: usize| surface_heights[lx * 18 + lz]))
        };
        // The centre is always a proto chunk: `bottom_y` above already requires it.
        let center = cache.get_center_chunk_mut();
        let sky_fill = SkyFill::from_surface(center_tops(), bottom_y, center.light.sky_light.len());
        sky_fill.mark(&mut center.light.sky_light);

        let rim_fill = SkyFill::from_surface(
            surface_heights.iter().copied(),
            bottom_y,
            center.light.sky_light.len(),
        );

        Self::fill_and_descend(
            cache,
            (start_x, start_z),
            bottom_y,
            &surface_heights,
            center_idx,
            sky_fill,
            rim_fill,
        );

        self.seed_shadowed_columns(
            cache,
            (start_x, start_z),
            bottom_y,
            &surface_heights,
            center_idx,
        );

        self.propagate_inner(cache, Some(center_idx));
    }

    /// Queues every lit cell a taller neighbouring column shadows.
    fn seed_shadowed_columns(
        &mut self,
        cache: &Cache,
        (start_x, start_z): (i32, i32),
        bottom_y: i32,
        surface_heights: &[i32; 18 * 18],
        center_idx: usize,
    ) {
        for z in start_z..start_z + 18 {
            let lz = (z - start_z) as usize;
            for x in start_x..start_x + 18 {
                let lx = (x - start_x) as usize;
                let top_y = surface_heights[lx * 18 + lz];

                let north_top = if lz > 0 {
                    surface_heights[lx * 18 + (lz - 1)]
                } else {
                    top_y
                };
                let south_top = if lz + 1 < 18 {
                    surface_heights[lx * 18 + (lz + 1)]
                } else {
                    top_y
                };
                let west_top = if lx > 0 {
                    surface_heights[(lx - 1) * 18 + lz]
                } else {
                    top_y
                };
                let east_top = if lx + 1 < 18 {
                    surface_heights[(lx + 1) * 18 + lz]
                } else {
                    top_y
                };

                let max_neighbor_top = north_top.max(south_top).max(west_top).max(east_top);
                if max_neighbor_top <= bottom_y {
                    continue;
                }

                // One chunk + one light guard for the column.
                let rel_x = (x >> 4) - cache.x;
                let rel_z = (z >> 4) - cache.z;
                if rel_x < 0 || rel_x >= cache.size || rel_z < 0 || rel_z >= cache.size {
                    continue;
                }
                let chunk_idx = (rel_x * cache.size + rel_z) as usize;
                let local_x = (x & 15) as usize;
                let local_z = (z & 15) as usize;
                let is_monotonic_descent =
                    chunk_idx == center_idx || cache.chunks[chunk_idx].is_unlit_proto();

                let mut level_guard = match &cache.chunks[chunk_idx] {
                    Chunk::Proto(_) => None,
                    Chunk::Level(c) => Some(
                        c.light_engine
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    ),
                };
                let column: &[LightContainer] = match (&cache.chunks[chunk_idx], &mut level_guard) {
                    (Chunk::Proto(c), _) => &c.light.sky_light,
                    (Chunk::Level(_), Some(guard)) => &guard.sky_light,
                    (Chunk::Level(_), None) => unreachable!("guard taken for every level chunk"),
                };

                // A roof at the ceiling puts the exclusive top above the column. That cell
                // reads as 0 and would end the centre scan before the lit cells below it.
                let column_top = bottom_y + (column.len() * 16) as i32 - 1;
                let scan_top = (max_neighbor_top - 1).min(column_top);
                if scan_top < bottom_y {
                    continue;
                }
                let top_sec = ((scan_top - bottom_y) >> 4) as usize;
                let shift = 4 * (local_x & 1);
                let col_byte_offset = (local_z << 3) + (local_x >> 1);

                'sections: for sec_idx in (0..=top_sec).rev() {
                    let sec_bottom_y = bottom_y + (sec_idx * 16) as i32;
                    let ly_hi = if sec_idx == top_sec {
                        (scan_top & 15) as usize
                    } else {
                        15
                    };
                    match &column[sec_idx] {
                        LightContainer::Empty(0) => {
                            if is_monotonic_descent && sec_bottom_y <= top_y {
                                break 'sections;
                            }
                        }
                        LightContainer::Empty(level) => {
                            let light = *level;
                            for ly in (0..=ly_hi).rev() {
                                let y = sec_bottom_y + ly as i32;
                                let skip_dir = (y >= top_y).then_some(BlockDirection::Up);
                                self.push(BlockPos(Vector3::new(x, y, z)), light, skip_dir);
                            }
                        }
                        LightContainer::Full(data) => {
                            for ly in (0..=ly_hi).rev() {
                                let light = (data[(ly << 7) + col_byte_offset] >> shift) & 0x0F;
                                let y = sec_bottom_y + ly as i32;
                                if light == 0 {
                                    if y <= top_y && is_monotonic_descent {
                                        break 'sections;
                                    }
                                    continue;
                                }
                                let skip_dir = (y >= top_y).then_some(BlockDirection::Up);
                                self.push(BlockPos(Vector3::new(x, y, z)), light, skip_dir);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Open sky above each of the 18x18 columns, then the descent through it.
    fn fill_and_descend(
        cache: &mut Cache,
        (start_x, start_z): (i32, i32),
        bottom_y: i32,
        surface_heights: &[i32; 18 * 18],
        center_idx: usize,
        sky_fill: SkyFill,
        rim_fill: SkyFill,
    ) {
        for z in start_z..start_z + 18 {
            let chunk_z = z >> 4;
            let local_z = (z & 15) as usize;
            let lz = (z - start_z) as usize;

            for x in start_x..start_x + 18 {
                let chunk_x = x >> 4;
                let local_x = (x & 15) as usize;
                let lx = (x - start_x) as usize;

                let top_y = surface_heights[lx * 18 + lz];

                let rel_x = chunk_x - cache.x;
                let rel_z = chunk_z - cache.z;

                if rel_x < 0 || rel_x >= cache.size || rel_z < 0 || rel_z >= cache.size {
                    continue;
                }

                let chunk_idx = (rel_x * cache.size + rel_z) as usize;
                // Sections the centre already holds as one uniform 15 need no column fill.
                let is_center = chunk_idx == center_idx;
                // `top_y` is exclusive: fill 15 from that air cell up, descend the solid below.
                let from_rel_y = (top_y - bottom_y).max(0) as usize;
                let descend_top = top_y - 1;

                // A lit rim chunk already holds what reached it horizontally; the descent
                // only knows this column and would overwrite that with a darker value.
                if !is_center && cache.chunks[chunk_idx].is_lit() {
                    continue;
                }

                match &mut cache.chunks[chunk_idx] {
                    Chunk::Proto(c) => {
                        let fill_end = if is_center {
                            sky_fill.fill_end()
                        } else {
                            rim_fill.fill_end().min(c.light.sky_light.len())
                        };
                        fill_sky_above(
                            &mut c.light.sky_light,
                            local_x,
                            local_z,
                            from_rel_y,
                            fill_end,
                        );
                        let map = c.flat_block_map.as_slice();
                        descend_sky_column(
                            &mut c.light.sky_light,
                            local_x,
                            local_z,
                            bottom_y,
                            descend_top,
                            |y| {
                                ProtoChunk::block_in(
                                    map,
                                    local_x as i32,
                                    y - bottom_y,
                                    local_z as i32,
                                )
                            },
                        );
                    }
                    Chunk::Level(c) => {
                        let mut light_engine = c
                            .light_engine
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        // Only a rim chunk can be a level chunk. A level chunk with
                        // `light_populated == false` may still hold preserved horizontal
                        // lighting (from `needs_relighting`), so only raise values here
                        // rather than overwriting brighter stored light.
                        let fill_end = light_engine.sky_light.len();
                        let mut changed = raise_sky_above(
                            &mut light_engine.sky_light,
                            local_x,
                            local_z,
                            from_rel_y,
                            fill_end,
                        );
                        c.section.with_blocks(|sections| {
                            changed |= raise_descend_sky_column(
                                &mut light_engine.sky_light,
                                local_x,
                                local_z,
                                bottom_y,
                                descend_top,
                                |y| {
                                    let rel = (y - bottom_y) as usize;
                                    sections.get(rel >> 4).map_or(BlockStateId::AIR, |section| {
                                        section.get(local_x, (y & 15) as usize, local_z)
                                    })
                                },
                            );
                        });
                        drop(light_engine);
                        if changed && !c.is_dirty() {
                            c.mark_dirty(true);
                        }
                    }
                }
            }
        }
    }
}
