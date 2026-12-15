//! Surface painting helpers: column topsoil/cliff rules, bedrock floor, and snow/ice caps.

use std::collections::BTreeMap;

use pumpkin_worldgen_math::grid::heightmap_slope;
use pumpkin_worldgen_math::rng::Xoroshiro128;

use crate::{BlockEntry, HeightmapKind, WorldgenChunkBuffer};

use super::SectionWriter;

/// Surface replacement palette for a single terrain column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnSurface {
    /// Block placed at the exposed surface (e.g. grass block or sand).
    pub top: u16,
    /// Subsurface filler block placed directly beneath `top` (e.g. dirt or sandstone).
    pub filler: u16,
    /// Number of subsurface filler blocks below `top`.
    pub filler_depth: u8,
    /// Block used for both surface and filler when `surface_y < sea_level` (e.g. gravel or sand).
    pub underwater: u16,
    /// Optional cliff block used instead of `top`, `filler`, and `underwater` when
    /// `slope >= slope_threshold`.
    pub cliff_block: Option<u16>,
    /// Minimum heightmap slope at which `cliff_block` overrides the normal surface.
    pub slope_threshold: f64,
    /// When `Some(state)`, only blocks matching `state` (typically stone) are replaced, leaving
    /// water, bedrock, ores, and air untouched. When `None`, any non-air block is replaced.
    pub replaceable: Option<u16>,
}

impl ColumnSurface {
    #[inline]
    fn can_replace(&self, current: u16) -> bool {
        self.replaceable
            .map_or(current != 0, |expected| current == expected)
    }

    #[inline]
    fn state_for(&self, offset: u8, cliff: Option<u16>, is_underwater: bool) -> u16 {
        cliff.unwrap_or(if is_underwater {
            self.underwater
        } else if offset == 0 {
            self.top
        } else {
            self.filler
        })
    }
}

/// Block storage a surface column walk reads and writes by world Y.
trait ColumnBlocks {
    /// State at `y`, or `None` when `y` is outside this storage.
    fn get(&mut self, y: i32) -> Option<u16>;
    fn set(&mut self, y: i32, state: u16);
}

/// A flat column slice starting at `min_y`.
struct SliceColumn<'a> {
    column: &'a mut [u16],
    min_y: i32,
}

impl SliceColumn<'_> {
    fn index(&self, y: i32) -> Option<usize> {
        usize::try_from(i64::from(y) - i64::from(self.min_y))
            .ok()
            .filter(|&idx| idx < self.column.len())
    }
}

impl ColumnBlocks for SliceColumn<'_> {
    fn get(&mut self, y: i32) -> Option<u16> {
        self.index(y).map(|idx| self.column[idx])
    }

    fn set(&mut self, y: i32, state: u16) {
        if let Some(idx) = self.index(y) {
            self.column[idx] = state;
        }
    }
}

/// Column `(x, z)` of contiguous sections starting at `min_section_y`.
struct SectionsColumn<'a> {
    sections: &'a mut [SectionWriter],
    min_section_y: i32,
    x: u8,
    z: u8,
}

impl SectionsColumn<'_> {
    fn section(&mut self, y: i32) -> Option<&mut SectionWriter> {
        let idx = usize::try_from(y.div_euclid(16).checked_sub(self.min_section_y)?).ok()?;
        self.sections.get_mut(idx)
    }
}

impl ColumnBlocks for SectionsColumn<'_> {
    fn get(&mut self, y: i32) -> Option<u16> {
        let (x, z) = (self.x, self.z);
        Some(self.section(y)?.get(x, local_y(y), z))
    }

    fn set(&mut self, y: i32, state: u16) {
        let (x, z) = (self.x, self.z);
        if let Some(section) = self.section(y) {
            section.set(x, local_y(y), z, state);
        }
    }
}

/// Column `(x, z)` of a chunk, loading each section from the host on first access.
struct LazyChunkColumn<'a> {
    chunk: &'a WorldgenChunkBuffer,
    sections: &'a mut BTreeMap<i32, SectionWriter>,
    min_y: i32,
    max_y: i32,
    x: u8,
    z: u8,
}

impl LazyChunkColumn<'_> {
    fn section(&mut self, y: i32) -> Option<&mut SectionWriter> {
        if y < self.min_y || y > self.max_y {
            return None;
        }
        let sec_y = y.div_euclid(16);
        let chunk = self.chunk;
        Some(
            self.sections
                .entry(sec_y)
                .or_insert_with(|| SectionWriter::from_chunk(chunk, sec_y)),
        )
    }
}

impl ColumnBlocks for LazyChunkColumn<'_> {
    fn get(&mut self, y: i32) -> Option<u16> {
        let (x, z) = (self.x, self.z);
        Some(self.section(y)?.get(x, local_y(y), z))
    }

    fn set(&mut self, y: i32, state: u16) {
        let (x, z) = (self.x, self.z);
        if let Some(section) = self.section(y) {
            section.set(x, local_y(y), z, state);
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "rem_euclid(16) is in 0..16"
)]
const fn local_y(y: i32) -> u8 {
    y.rem_euclid(16) as u8
}

/// Walks down from `surface_y` for `0..=max_offset`, skipping rows outside `blocks` and asking
/// `layer(offset, current)` for each row's new state. Stops when `layer` returns `None`.
/// Returns `true` if any block changed.
fn walk_layers(
    blocks: &mut impl ColumnBlocks,
    surface_y: i32,
    max_offset: u8,
    mut layer: impl FnMut(u8, u16) -> Option<u16>,
) -> bool {
    let mut changed = false;
    for offset in 0..=max_offset {
        let Some(y) = surface_y.checked_sub(i32::from(offset)) else {
            break;
        };
        let Some(current) = blocks.get(y) else {
            continue;
        };
        let Some(next) = layer(offset, current) else {
            break;
        };
        if current != next {
            blocks.set(y, next);
            changed = true;
        }
    }
    changed
}

/// Walks down from `surface_y` for `0..=filler_depth`, stopping at the first block `surface` may
/// not replace. Returns `true` if any block changed.
fn paint_column(
    blocks: &mut impl ColumnBlocks,
    surface_y: i32,
    sea_level: i32,
    slope: f64,
    surface: &ColumnSurface,
) -> bool {
    let cliff = surface
        .cliff_block
        .filter(|_| slope >= surface.slope_threshold);
    let is_underwater = surface_y < sea_level;
    walk_layers(
        blocks,
        surface_y,
        surface.filler_depth,
        |offset, current| {
            surface
                .can_replace(current)
                .then(|| surface.state_for(offset, cliff, is_underwater))
        },
    )
}

/// Visits every column of `chunk` whose `heights` entry lies inside the world, lazily loading the
/// sections it touches, then flushes the dirty ones.
fn for_each_chunk_column(
    chunk: &WorldgenChunkBuffer,
    heights: &[i32; 256],
    mut paint: impl FnMut(u8, u8, i32, &mut LazyChunkColumn<'_>),
) {
    let height = chunk.get_height();
    if height == 0 {
        return;
    }
    let min_y = chunk.get_min_y();
    let max_y = min_y.saturating_add_unsigned(height - 1);
    let mut sections: BTreeMap<i32, SectionWriter> = BTreeMap::new();

    for x in 0u8..16 {
        for z in 0u8..16 {
            let surface_y = heights[usize::from(x) * 16 + usize::from(z)];
            if surface_y < min_y || surface_y > max_y {
                continue;
            }
            let mut column = LazyChunkColumn {
                chunk,
                sections: &mut sections,
                min_y,
                max_y,
                x,
                z,
            };
            paint(x, z, surface_y, &mut column);
        }
    }

    for (sec_y, mut section) in sections {
        section.flush_if_dirty(chunk, sec_y);
    }
}

/// Applies column surface rules, bedrock floors, and snow/ice caps to chunks.
pub struct SurfacePainter;

impl SurfacePainter {
    /// Paints a vertical column slice representing `column_min_y..column_min_y + column.len()`.
    ///
    /// Walks downward from `surface_y` for `0..=filler_depth`, skipping rows outside `column` and
    /// stopping at the first block that does not match `surface.replaceable` (or air when
    /// `replaceable` is `None`). Returns `true` if at least one block in `column` changed.
    pub fn paint_column_slice(
        column: &mut [u16],
        column_min_y: i32,
        surface_y: i32,
        sea_level: i32,
        slope: f64,
        surface: &ColumnSurface,
    ) -> bool {
        paint_column(
            &mut SliceColumn {
                column,
                min_y: column_min_y,
            },
            surface_y,
            sea_level,
            slope,
            surface,
        )
    }

    /// Paints surface rules across contiguous `sections` starting at `min_section_y` using
    /// per-column surfaces returned by `surface_at(x, z, surface_y, slope)`.
    ///
    /// `heights` must be solid terrain heights (e.g. noise heights or `HeightmapKind::OceanFloor`),
    /// not `HeightmapKind::WorldSurface` which includes water. Slope is computed with
    /// [`pumpkin_worldgen_math::grid::heightmap_slope`].
    pub fn paint_sections_from_heightmap<F>(
        sections: &mut [SectionWriter],
        min_section_y: i32,
        heights: &[i32; 256],
        sea_level: i32,
        mut surface_at: F,
    ) where
        F: FnMut(u8, u8, i32, f64) -> ColumnSurface,
    {
        if sections.is_empty() {
            return;
        }
        for x in 0u8..16 {
            for z in 0u8..16 {
                let surface_y = heights[usize::from(x) * 16 + usize::from(z)];
                let slope = heightmap_slope(heights, usize::from(x), usize::from(z));
                let surface = surface_at(x, z, surface_y, slope);
                paint_column(
                    &mut SectionsColumn {
                        sections,
                        min_section_y,
                        x,
                        z,
                    },
                    surface_y,
                    sea_level,
                    slope,
                    &surface,
                );
            }
        }
    }

    /// Paints a column slice with arbitrary layers, walking down from `surface_y`.
    ///
    /// `layer(offset, current)` returns the state for the row `offset` blocks below `surface_y`,
    /// or `None` to stop; return `Some(current)` to keep a row and continue. Rows outside `column`
    /// are skipped, and the walk ends after offset 255. Returns `true` if any block changed.
    pub fn paint_column_slice_with<F>(
        column: &mut [u16],
        column_min_y: i32,
        surface_y: i32,
        layer: F,
    ) -> bool
    where
        F: FnMut(u8, u16) -> Option<u16>,
    {
        walk_layers(
            &mut SliceColumn {
                column,
                min_y: column_min_y,
            },
            surface_y,
            u8::MAX,
            layer,
        )
    }

    /// Paints arbitrary layers down from each `heights` column across contiguous `sections`
    /// starting at `min_section_y`.
    ///
    /// `layer_at(x, z, surface_y, offset, current)` works as in [`Self::paint_column_slice_with`].
    pub fn paint_sections_with<F>(
        sections: &mut [SectionWriter],
        min_section_y: i32,
        heights: &[i32; 256],
        mut layer_at: F,
    ) where
        F: FnMut(u8, u8, i32, u8, u16) -> Option<u16>,
    {
        if sections.is_empty() {
            return;
        }
        for x in 0u8..16 {
            for z in 0u8..16 {
                let surface_y = heights[usize::from(x) * 16 + usize::from(z)];
                walk_layers(
                    &mut SectionsColumn {
                        sections,
                        min_section_y,
                        x,
                        z,
                    },
                    surface_y,
                    u8::MAX,
                    |offset, current| layer_at(x, z, surface_y, offset, current),
                );
            }
        }
    }

    /// Paints arbitrary layers down from each `heights` column of `chunk`, lazily loading only the
    /// sections the walks touch and flushing the dirty ones. Columns outside the world are skipped.
    ///
    /// `layer_at(x, z, surface_y, offset, current)` works as in [`Self::paint_column_slice_with`].
    /// Do not issue direct host block writes to painted sections inside `layer_at`; flushing the
    /// cached section buffer would overwrite them.
    pub fn apply_layers_from_heightmap<F>(
        chunk: &WorldgenChunkBuffer,
        heights: &[i32; 256],
        mut layer_at: F,
    ) where
        F: FnMut(u8, u8, i32, u8, u16) -> Option<u16>,
    {
        for_each_chunk_column(chunk, heights, |x, z, surface_y, column| {
            walk_layers(column, surface_y, u8::MAX, |offset, current| {
                layer_at(x, z, surface_y, offset, current)
            });
        });
    }

    /// Applies per-column surface rules across an entire chunk in bulk, lazily loading only the
    /// sections actually touched by surface bands and flushing dirty sections back to the host.
    /// Columns outside the world's Y range are skipped. Do not issue direct host block writes to
    /// painted sections inside `surface_at`.
    ///
    /// `heights` must be solid terrain heights (e.g. noise heights or `HeightmapKind::OceanFloor`),
    /// not `HeightmapKind::WorldSurface`.
    pub fn apply_surface_from_heightmap<F>(
        chunk: &WorldgenChunkBuffer,
        heights: &[i32; 256],
        sea_level: i32,
        mut surface_at: F,
    ) where
        F: FnMut(u8, u8, i32, f64) -> ColumnSurface,
    {
        for_each_chunk_column(chunk, heights, |x, z, surface_y, column| {
            let slope = heightmap_slope(heights, usize::from(x), usize::from(z));
            let surface = surface_at(x, z, surface_y, slope);
            paint_column(column, surface_y, sea_level, slope, &surface);
        });
    }

    /// Reads the vertical surface band at `(x, z)` and applies `surface` in up to two bulk FFI
    /// calls. Prefer [`Self::apply_surface_from_heightmap`] when painting a full chunk.
    pub fn apply_column_surface(
        chunk: &WorldgenChunkBuffer,
        x: u8,
        z: u8,
        surface_y: i32,
        sea_level: i32,
        slope: f64,
        surface: &ColumnSurface,
    ) {
        let min_y = chunk.get_min_y();
        if surface_y < min_y {
            return;
        }
        let band_min = surface_y
            .saturating_sub(i32::from(surface.filler_depth))
            .max(min_y);
        let mut column = chunk.get_column_blocks(x, z, band_min, surface_y);
        if column.is_empty() {
            return;
        }
        if Self::paint_column_slice(&mut column, band_min, surface_y, sea_level, slope, surface) {
            chunk.set_column_blocks(x, z, band_min, &column);
        }
    }

    /// Generates a bedrock floor with a linear gradient over `min_y..min_y + thickness`
    /// and writes it in a single `set_blocks_batch` call.
    ///
    /// Pass a per-chunk seeded `rng` (e.g. from `ChunkRng`) so adjacent chunks do not repeat the
    /// same bedrock pattern. `min_y` is typically `chunk.get_min_y()`.
    pub fn apply_bedrock_floor(
        chunk: &WorldgenChunkBuffer,
        min_y: i32,
        thickness: u8,
        bedrock_state: u16,
        rng: &mut Xoroshiro128,
    ) {
        if thickness == 0 {
            return;
        }
        let mut entries = Vec::with_capacity(256 * usize::from(thickness));
        let denom = f64::from(thickness);
        for offset in 0..thickness {
            let y = min_y.saturating_add(i32::from(offset));
            let chance = f64::from(thickness - offset) / denom;
            for x in 0u8..16 {
                for z in 0u8..16 {
                    if offset == 0 || rng.next_f64() < chance {
                        entries.push(BlockEntry::new(x, y, z, bedrock_state));
                    }
                }
            }
        }
        if !entries.is_empty() {
            chunk.set_blocks_batch(&entries);
        }
    }

    /// Places snow layers above `snow_y` on sky-exposed dry surfaces and freezes sky-exposed
    /// `water_state` at `sea_level - 1` into `ice_state` when exposed above the snow line, writing everything
    /// in a single `set_blocks_batch` call.
    ///
    /// `heights` must be solid terrain heights (e.g. noise heights or `HeightmapKind::OceanFloor`).
    pub fn apply_snow_and_ice(
        chunk: &WorldgenChunkBuffer,
        heights: &[i32; 256],
        sea_level: i32,
        snow_y: i32,
        snow_layer: u16,
        ice_state: u16,
        water_state: u16,
    ) {
        let height = chunk.get_height();
        if height == 0 {
            return;
        }
        let min_y = chunk.get_min_y();
        let max_y = min_y.saturating_add_unsigned(height - 1);

        // Sky exposure is checked per candidate column: the host scans one column per
        // `get_top_y_by_kind` call but all 256 for a full heightmap read.
        let water_y = sea_level.saturating_sub(1);
        let can_freeze = water_y >= snow_y && water_y >= min_y && water_y <= max_y;
        let mut sea_section: Option<SectionWriter> = None;
        let mut entries = Vec::with_capacity(256);

        for x in 0u8..16 {
            for z in 0u8..16 {
                let idx = (x as usize) * 16 + (z as usize);
                let h = heights[idx];
                let snow = h >= snow_y && h >= min_y && h < max_y;
                let freeze = h < water_y && can_freeze;
                if !snow && !freeze {
                    continue;
                }
                let top = chunk.get_top_y_by_kind(x, z, HeightmapKind::WorldSurface);
                if snow && top == h {
                    entries.push(BlockEntry::new(x, h + 1, z, snow_layer));
                } else if freeze && top == water_y {
                    let sec = sea_section.get_or_insert_with(|| {
                        SectionWriter::from_chunk(chunk, water_y.div_euclid(16))
                    });
                    if sec.get(x, local_y(water_y), z) == water_state {
                        entries.push(BlockEntry::new(x, water_y, z, ice_state));
                    }
                }
            }
        }

        if !entries.is_empty() {
            chunk.set_blocks_batch(&entries);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ColumnSurface, SectionWriter, SurfacePainter};

    #[test]
    fn column_surface_applies_grass_underwater_cliff_and_replaceable_rules() {
        let surface = ColumnSurface {
            top: 10,
            filler: 11,
            filler_depth: 3,
            underwater: 12,
            cliff_block: Some(13),
            slope_threshold: 2.5,
            replaceable: Some(1),
        };

        // Normal dry column stops at non-replaceable bedrock/ore (7) at index 1.
        let mut dry = [1, 7, 1, 1, 1];
        assert!(SurfacePainter::paint_column_slice(
            &mut dry, 60, 64, 62, 1.0, &surface
        ));
        assert_eq!(dry, [1, 7, 11, 11, 10]);

        // Unchanged water-topped column returns false (does not overwrite water).
        let mut water_top = [1, 1, 1, 1, 9];
        assert!(!SurfacePainter::paint_column_slice(
            &mut water_top,
            60,
            64,
            62,
            0.0,
            &surface
        ));
        assert_eq!(water_top, [1, 1, 1, 1, 9]);

        // Underwater column uses underwater block for top + filler.
        let mut wet = [1, 1, 1, 1, 1];
        assert!(SurfacePainter::paint_column_slice(
            &mut wet, 55, 59, 62, 0.5, &surface
        ));
        assert_eq!(wet, [1, 12, 12, 12, 12]);

        // Steep column uses cliff block.
        let mut cliff = [1, 1, 1, 1, 1];
        assert!(SurfacePainter::paint_column_slice(
            &mut cliff, 60, 64, 62, 3.0, &surface
        ));
        assert_eq!(cliff, [1, 13, 13, 13, 13]);
    }

    #[test]
    fn bulk_section_surface_painter_crosses_section_boundary_and_detects_cliffs() {
        let surface = ColumnSurface {
            top: 10,
            filler: 11,
            filler_depth: 3,
            underwater: 12,
            cliff_block: Some(13),
            slope_threshold: 3.0,
            replaceable: Some(1),
        };

        // Flat terrain at y=65 (section 4, local_y=1) with filler reaching down to y=62 (section 3, local_y=14).
        let mut heights = [65i32; 256];
        // Steep cliff at (8, 8) -> (9, 8)
        heights[9 * 16 + 8] = 73;

        let mut sections = vec![SectionWriter::new(1), SectionWriter::new(1)];
        // Section 3 (y=48..=63) and section 4 (y=64..=79): clear air above height.
        for x in 0u8..16 {
            for z in 0u8..16 {
                let h = heights[(x as usize) * 16 + (z as usize)];
                for ly in 0u8..16 {
                    if 64 + i32::from(ly) > h {
                        sections[1].set(x, ly, z, 0);
                    }
                }
            }
        }

        SurfacePainter::paint_sections_from_heightmap(
            &mut sections,
            3,
            &heights,
            62,
            |_, _, _, _| surface,
        );

        // Flat column (2, 2): y=65 top, y=64/63/62 filler, y=61 untouched stone.
        assert_eq!(sections[1].get(2, 1, 2), 10);
        assert_eq!(sections[1].get(2, 0, 2), 11);
        assert_eq!(sections[0].get(2, 15, 2), 11);
        assert_eq!(sections[0].get(2, 14, 2), 11);
        assert_eq!(sections[0].get(2, 13, 2), 1);

        // Steep cliff column (8, 8): slope = (73 - 65) / 2 = 4.0 >= 3.0 -> cliff_block.
        assert_eq!(sections[1].get(8, 1, 8), 13);

        // Filler reaching down into a single loaded lower section when surface_y is above it.
        let mut lower_only = vec![SectionWriter::new(1)];
        SurfacePainter::paint_sections_from_heightmap(
            &mut lower_only,
            3,
            &heights,
            62,
            |_, _, _, _| surface,
        );
        assert_eq!(lower_only[0].get(2, 15, 2), 11); // y=63 filler
        assert_eq!(lower_only[0].get(2, 14, 2), 11); // y=62 filler
        assert_eq!(lower_only[0].get(2, 13, 2), 1); // y=61 untouched
    }
}
