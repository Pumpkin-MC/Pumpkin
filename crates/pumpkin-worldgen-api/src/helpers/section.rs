//! Section-buffered chunk writing and heightmap / 3D-density terrain builders.

use core::ops::RangeInclusive;

use pumpkin_worldgen_math::grid::TrilinearCellGrid3D;

use crate::WorldgenChunkBuffer;

/// Number of blocks in a 16x16x16 chunk section.
pub const SECTION_VOLUME: usize = 4096;

/// Guest-side 16x16x16 section buffer flushed in a single `set_section_blocks` FFI call.
///
/// Block indices follow Pumpkin's section layout: `local_y * 256 + z * 16 + x`.
#[derive(Debug, Clone)]
pub struct SectionWriter {
    blocks: [u16; SECTION_VOLUME],
    dirty: bool,
}

impl Default for SectionWriter {
    fn default() -> Self {
        Self::empty()
    }
}

impl SectionWriter {
    /// Creates an empty (all-air, state ID `0`) section buffer.
    #[must_use]
    pub const fn empty() -> Self {
        Self::new(0)
    }

    /// Creates a section buffer filled with `fill_state`.
    #[must_use]
    pub const fn new(fill_state: u16) -> Self {
        Self {
            blocks: [fill_state; SECTION_VOLUME],
            dirty: fill_state != 0,
        }
    }

    /// Loads an existing 16x16x16 section directly from the host chunk buffer without intermediate
    /// heap allocation.
    ///
    /// If `section_y` is out of bounds or the host returns fewer than `4096` blocks, the unwritten
    /// tail remains air (`0`).
    #[must_use]
    pub fn from_chunk(chunk: &WorldgenChunkBuffer, section_y: i32) -> Self {
        let mut writer = Self::empty();
        chunk.read_section_into(section_y, &mut writer.blocks);
        writer
    }

    /// Flat index for local coordinates `(x, local_y, z)` in `0..16`.
    #[inline]
    #[must_use]
    pub const fn index(x: u8, local_y: u8, z: u8) -> Option<usize> {
        if x < 16 && local_y < 16 && z < 16 {
            Some(((local_y as usize) << 8) | ((z as usize) << 4) | (x as usize))
        } else {
            None
        }
    }

    /// Returns the state ID at `(x, local_y, z)`, or `0` if out of bounds.
    #[inline]
    #[must_use]
    pub const fn get(&self, x: u8, local_y: u8, z: u8) -> u16 {
        match Self::index(x, local_y, z) {
            Some(idx) => self.blocks[idx],
            None => 0,
        }
    }

    /// Sets the state ID at `(x, local_y, z)`. Out-of-bounds coordinates are ignored.
    #[inline]
    pub const fn set(&mut self, x: u8, local_y: u8, z: u8, state_id: u16) {
        if let Some(idx) = Self::index(x, local_y, z)
            && self.blocks[idx] != state_id
        {
            self.blocks[idx] = state_id;
            self.dirty = true;
        }
    }

    /// Fills the entire section with `state_id`.
    pub fn fill(&mut self, state_id: u16) {
        self.blocks.fill(state_id);
        self.dirty = true;
    }

    /// Clears the section to air (`0`) and resets the dirty flag.
    pub fn clear(&mut self) {
        self.blocks.fill(0);
        self.dirty = false;
    }

    /// Fills a single horizontal slice `local_y` (`0..16`) with `state_id`.
    pub fn fill_layer(&mut self, local_y: u8, state_id: u16) {
        if local_y >= 16 {
            return;
        }
        let start = (local_y as usize) << 8;
        self.blocks[start..start + 256].fill(state_id);
        self.dirty = true;
    }

    /// Fills an inclusive local cuboid `(min_x..=max_x, min_y..=max_y, min_z..=max_z)`.
    #[expect(clippy::too_many_arguments, reason = "two corners and a state")]
    pub fn fill_cuboid(
        &mut self,
        min_x: u8,
        min_y: u8,
        min_z: u8,
        max_x: u8,
        max_y: u8,
        max_z: u8,
        state_id: u16,
    ) {
        if min_x > max_x || min_y > max_y || min_z > max_z {
            return;
        }
        let max_x = max_x.min(15);
        let max_y = max_y.min(15);
        let max_z = max_z.min(15);
        if min_x > max_x || min_y > max_y || min_z > max_z {
            return;
        }
        for y in min_y..=max_y {
            let y_base = (y as usize) << 8;
            for z in min_z..=max_z {
                let row_start = y_base | ((z as usize) << 4) | (min_x as usize);
                let row_end = y_base | ((z as usize) << 4) | (max_x as usize);
                self.blocks[row_start..=row_end].fill(state_id);
            }
        }
        self.dirty = true;
    }

    /// Whether any block in the section was modified since creation or last clear/flush.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Whether every block in the section is air (`0`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.blocks.iter().all(|&b| b == 0)
    }

    /// Raw 4096-entry section slice in `local_y * 256 + z * 16 + x` order.
    #[must_use]
    pub const fn as_slice(&self) -> &[u16; SECTION_VOLUME] {
        &self.blocks
    }

    /// Mutable raw 4096-entry section slice. Marks the section dirty.
    pub const fn as_mut_slice(&mut self) -> &mut [u16; SECTION_VOLUME] {
        self.dirty = true;
        &mut self.blocks
    }

    /// Writes the full section buffer to the host chunk in one FFI call.
    pub fn flush(&mut self, chunk: &WorldgenChunkBuffer, section_y: i32) {
        chunk.set_section_blocks(section_y, &self.blocks);
        self.dirty = false;
    }

    /// Writes the section buffer only if it has been modified and `section_y` lies within `chunk`.
    /// Returns `true` if flushed.
    pub fn flush_if_dirty(&mut self, chunk: &WorldgenChunkBuffer, section_y: i32) -> bool {
        if !self.dirty {
            return false;
        }
        let height = chunk.get_height();
        if height == 0 {
            return false;
        }
        let min_y = chunk.get_min_y();
        let min_sec = min_y.div_euclid(16);
        let max_sec = min_y.saturating_add_unsigned(height - 1).div_euclid(16);
        if section_y < min_sec || section_y > max_sec {
            return false;
        }
        self.flush(chunk, section_y);
        true
    }
}

/// Builds chunk terrain into [`SectionWriter`] buffers from 2D heightmaps or 3D density grids.
///
/// The `fill_from_*` methods assume a fresh empty chunk and skip flushing all-air sections.
/// If you need to overwrite an already-populated chunk (for example after `chunk.run_vanilla()`),
/// populate a [`SectionWriter`] and call [`SectionWriter::flush`] explicitly for every section.
pub struct HeightmapChunkBuilder;

impl HeightmapChunkBuilder {
    /// Populates a single section buffer from a `[x * 16 + z]` 2D heightmap.
    ///
    /// Columns are filled with `stone` for `world_y <= height`, `fluid` for
    /// `height < world_y < sea_level`, and `bedrock` (when `Some`) at `world_y == min_y`.
    /// `min_y` must be a multiple of 16, as every dimension's is. Returns `true` if at least one
    /// non-air block was written.
    #[expect(clippy::too_many_arguments, reason = "explicit terrain palette inputs")]
    pub fn fill_section_from_heightmap(
        section: &mut SectionWriter,
        section_y: i32,
        heights: &[i32; 256],
        min_y: i32,
        sea_level: i32,
        stone: u16,
        fluid: u16,
        bedrock: Option<u16>,
    ) -> bool {
        section.clear();
        let base_y = section_y.saturating_mul(16);
        let top_y = base_y.saturating_add(15);

        let mut max_fill = heights
            .iter()
            .copied()
            .max()
            .unwrap_or(min_y.saturating_sub(1));
        if fluid != 0 {
            max_fill = max_fill.max(sea_level.saturating_sub(1));
        }
        if top_y < min_y || (base_y > max_fill && bedrock.is_none_or(|_| base_y > min_y)) {
            return false;
        }

        let fill_top = max_fill.max(if bedrock.is_some() { min_y } else { max_fill });
        #[expect(clippy::cast_possible_truncation, reason = "clamped to 0..=15")]
        let y_end = fill_top.saturating_sub(base_y).clamp(0, 15).cast_unsigned() as u8;

        let mut any_non_air = false;
        for local_y in 0..=y_end {
            let world_y = base_y.saturating_add(i32::from(local_y));
            let y_offset = (local_y as usize) << 8;
            if let Some(bedrock_state) = bedrock
                && world_y == min_y
            {
                if bedrock_state != 0 {
                    section.blocks[y_offset..y_offset + 256].fill(bedrock_state);
                    any_non_air = true;
                }
                continue;
            }
            let below_sea = world_y < sea_level;
            for z in 0usize..16 {
                let row_offset = y_offset | (z << 4);
                for x in 0usize..16 {
                    let h = heights[(x << 4) | z];
                    let state = if world_y <= h {
                        stone
                    } else if below_sea {
                        fluid
                    } else {
                        0
                    };
                    if state != 0 {
                        section.blocks[row_offset | x] = state;
                        any_non_air = true;
                    }
                }
            }
        }
        section.dirty = any_non_air;
        any_non_air
    }

    /// Fills all non-empty sections of a fresh `chunk` from a `[x * 16 + z]` 2D heightmap.
    ///
    /// All-air sections are skipped rather than flushed.
    pub fn fill_from_heightmap(
        chunk: &WorldgenChunkBuffer,
        heights: &[i32; 256],
        sea_level: i32,
        stone: u16,
        fluid: u16,
        bedrock: Option<u16>,
    ) {
        let Some(range) = chunk_section_range(chunk) else {
            return;
        };
        let min_y = chunk.get_min_y();
        let mut section = SectionWriter::empty();
        for section_y in range {
            if Self::fill_section_from_heightmap(
                &mut section,
                section_y,
                heights,
                min_y,
                sea_level,
                stone,
                fluid,
                bedrock,
            ) {
                section.flush(chunk, section_y);
            }
        }
    }

    /// Populates a single section buffer using a custom `block_at(x, world_y, z, surface_y)`
    /// closure for each block in the section (e.g. deepslate below `y = 0`, biome-specific strata).
    ///
    /// Returns `true` if at least one non-air block was written.
    pub fn fill_section_from_heightmap_with<F>(
        section: &mut SectionWriter,
        section_y: i32,
        heights: &[i32; 256],
        mut block_at: F,
    ) -> bool
    where
        F: FnMut(u8, i32, u8, i32) -> u16,
    {
        section.clear();
        let base_y = section_y.saturating_mul(16);
        let mut any_non_air = false;

        for local_y in 0u8..16 {
            let world_y = base_y.saturating_add(i32::from(local_y));
            let y_offset = (local_y as usize) << 8;
            for z in 0u8..16 {
                let row_offset = y_offset | ((z as usize) << 4);
                for x in 0u8..16 {
                    let h = heights[((x as usize) << 4) | (z as usize)];
                    let state = block_at(x, world_y, z, h);
                    if state != 0 {
                        section.blocks[row_offset | (x as usize)] = state;
                        any_non_air = true;
                    }
                }
            }
        }
        section.dirty = any_non_air;
        any_non_air
    }

    /// Fills all non-empty sections of a fresh `chunk` using a custom
    /// `block_at(x, world_y, z, surface_y)` closure, flushing one `set_section_blocks` call per
    /// non-empty section. All-air sections are skipped.
    pub fn fill_from_heightmap_with<F>(
        chunk: &WorldgenChunkBuffer,
        heights: &[i32; 256],
        mut block_at: F,
    ) where
        F: FnMut(u8, i32, u8, i32) -> u16,
    {
        let Some(range) = chunk_section_range(chunk) else {
            return;
        };
        let mut section = SectionWriter::empty();
        for section_y in range {
            if Self::fill_section_from_heightmap_with(
                &mut section,
                section_y,
                heights,
                &mut block_at,
            ) {
                section.flush(chunk, section_y);
            }
        }
    }

    /// Populates a single section buffer from a [`TrilinearCellGrid3D`].
    ///
    /// Positive density (`> 0.0`) places `stone`; non-positive density below `sea_level`
    /// places `fluid`. Returns `true` if at least one non-air block was written.
    pub fn fill_section_from_density_3d(
        section: &mut SectionWriter,
        section_y: i32,
        grid: &TrilinearCellGrid3D,
        sea_level: i32,
        stone: u16,
        fluid: u16,
    ) -> bool {
        Self::fill_section_from_density_3d_with(section, section_y, grid, |_x, world_y, _z, d| {
            if d > 0.0 {
                stone
            } else if world_y < sea_level {
                fluid
            } else {
                0
            }
        })
    }

    /// Populates a single section buffer from a [`TrilinearCellGrid3D`] using a custom
    /// `block_at(x, world_y, z, density)` closure.
    ///
    /// Returns `true` if at least one non-air block was written.
    pub fn fill_section_from_density_3d_with<F>(
        section: &mut SectionWriter,
        section_y: i32,
        grid: &TrilinearCellGrid3D,
        mut block_at: F,
    ) -> bool
    where
        F: FnMut(u8, i32, u8, f64) -> u16,
    {
        section.clear();
        let base_y = section_y.saturating_mul(16);
        let mut any_non_air = false;

        for local_y in 0u8..16 {
            let world_y = base_y.saturating_add(i32::from(local_y));
            let y_offset = (local_y as usize) << 8;
            for z in 0u8..16 {
                let row_offset = y_offset | ((z as usize) << 4);
                for x in 0u8..16 {
                    let density = grid.get(x as usize, world_y, z as usize);
                    let state = block_at(x, world_y, z, density);
                    if state != 0 {
                        section.blocks[row_offset | (x as usize)] = state;
                        any_non_air = true;
                    }
                }
            }
        }
        section.dirty = any_non_air;
        any_non_air
    }

    /// Fills all non-empty sections of a fresh `chunk` from a [`TrilinearCellGrid3D`].
    /// All-air sections are skipped.
    pub fn fill_from_density_3d(
        chunk: &WorldgenChunkBuffer,
        grid: &TrilinearCellGrid3D,
        sea_level: i32,
        stone: u16,
        fluid: u16,
    ) {
        Self::fill_from_density_3d_with(chunk, grid, |_x, world_y, _z, d| {
            if d > 0.0 {
                stone
            } else if world_y < sea_level {
                fluid
            } else {
                0
            }
        });
    }

    /// Fills all non-empty sections of a fresh `chunk` from a [`TrilinearCellGrid3D`] using a
    /// custom `block_at(x, world_y, z, density)` closure. All-air sections are skipped.
    pub fn fill_from_density_3d_with<F>(
        chunk: &WorldgenChunkBuffer,
        grid: &TrilinearCellGrid3D,
        mut block_at: F,
    ) where
        F: FnMut(u8, i32, u8, f64) -> u16,
    {
        let Some(range) = chunk_section_range(chunk) else {
            return;
        };
        let mut section = SectionWriter::empty();
        for section_y in range {
            if Self::fill_section_from_density_3d_with(&mut section, section_y, grid, &mut block_at)
            {
                section.flush(chunk, section_y);
            }
        }
    }
}

fn chunk_section_range(chunk: &WorldgenChunkBuffer) -> Option<RangeInclusive<i32>> {
    let height = chunk.get_height();
    if height == 0 {
        return None;
    }
    let min_y = chunk.get_min_y();
    let max_y = min_y.saturating_add_unsigned(height - 1);
    Some(min_y.div_euclid(16)..=max_y.div_euclid(16))
}

#[cfg(test)]
mod tests {
    use pumpkin_worldgen_math::grid::TrilinearCellGrid3D;

    use super::{HeightmapChunkBuilder, SectionWriter};

    #[test]
    fn section_writer_layout_matches_host_order() {
        let mut writer = SectionWriter::empty();
        writer.set(3, 5, 7, 42);
        assert_eq!(writer.as_slice()[5 * 256 + 7 * 16 + 3], 42);
        assert_eq!(writer.get(3, 5, 7), 42);
        assert_eq!(writer.get(16, 0, 0), 0);
        assert!(writer.is_dirty());
    }

    #[test]
    fn heightmap_section_fills_stone_fluid_and_bedrock() {
        let mut heights = [60i32; 256];
        heights[2 * 16 + 4] = 66;
        let mut section = SectionWriter::empty();

        // Section 4 covers Y = 64..=79, sea_level = 63 (fluid below section), stone up to 66 at (2, 4).
        let wrote = HeightmapChunkBuilder::fill_section_from_heightmap(
            &mut section,
            4,
            &heights,
            -64,
            63,
            1,
            2,
            Some(7),
        );
        assert!(wrote);
        assert_eq!(section.get(2, 0, 4), 1); // y=64
        assert_eq!(section.get(2, 2, 4), 1); // y=66
        assert_eq!(section.get(2, 3, 4), 0); // y=67
        assert_eq!(section.get(0, 0, 0), 0); // h=60 < 64

        // Section 3 covers Y = 48..=63: (0, 0) has stone <= 60, fluid 61..=62.
        let wrote = HeightmapChunkBuilder::fill_section_from_heightmap(
            &mut section,
            3,
            &heights,
            -64,
            63,
            1,
            2,
            Some(7),
        );
        assert!(wrote);
        assert_eq!(section.get(0, 12, 0), 1); // y=60
        assert_eq!(section.get(0, 13, 0), 2); // y=61
        assert_eq!(section.get(0, 14, 0), 2); // y=62
        assert_eq!(section.get(0, 15, 0), 0); // y=63

        // Section -4 covers Y = -64..=-49: bedrock at y=-64.
        let wrote = HeightmapChunkBuilder::fill_section_from_heightmap(
            &mut section,
            -4,
            &heights,
            -64,
            63,
            1,
            2,
            Some(7),
        );
        assert!(wrote);
        assert_eq!(section.get(0, 0, 0), 7);
        assert_eq!(section.get(0, 1, 0), 1);
    }

    #[test]
    fn density_section_fills_positive_stone_and_submerged_fluid() {
        let grid =
            TrilinearCellGrid3D::sample_chunk(0, 32, 4, 8, |_lx, wy, _lz| f64::from(10 - wy));
        let mut section = SectionWriter::empty();
        let wrote =
            HeightmapChunkBuilder::fill_section_from_density_3d(&mut section, 0, &grid, 12, 1, 2);
        assert!(wrote);
        assert_eq!(section.get(5, 9, 5), 1); // density = +1 -> stone
        assert_eq!(section.get(5, 10, 5), 2); // density = 0, y <= 12 -> fluid
        assert_eq!(section.get(5, 13, 5), 0); // density = -3, y > 12 -> air
    }

    #[test]
    fn custom_heightmap_filler_supports_deepslate_transition() {
        let heights = [20i32; 256];
        let mut section = SectionWriter::empty();
        let wrote = HeightmapChunkBuilder::fill_section_from_heightmap_with(
            &mut section,
            -1,
            &heights,
            |_x, world_y, _z, surface_y| {
                if world_y > surface_y {
                    0
                } else if world_y < 0 {
                    9
                } else {
                    1
                }
            },
        );
        assert!(wrote);
        assert_eq!(section.get(0, 15, 0), 9); // y = -1 -> deepslate
    }
}
