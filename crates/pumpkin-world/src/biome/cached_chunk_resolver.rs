use std::ops::Range;
use std::sync::PoisonError;

use dashmap::DashMap;
use pumpkin_util::math::{square_f64, vector2::Vector2};
use rustc_hash::FxBuildHasher;

use crate::chunk::ChunkData;
use crate::chunk::palette::SectionBiomePalette;
use crate::generation::biome::corner_offset;
use crate::level::SyncChunk;

const QUART_PER_SECTION: usize = 4;
const MARGIN: usize = 1;
const SIZE: usize = QUART_PER_SECTION + 2 * MARGIN;
const CELLS: usize = SIZE - 1;
const SPANS: [(i32, Range<usize>); 3] = [(-1, 0..MARGIN), (0, MARGIN..CELLS), (1, CELLS..SIZE)];

#[derive(Debug, PartialEq, Eq)]
pub struct CachedChunkBiomeResolver {
    noise_biomes: Box<[u8]>,
    biome_zoom_seed: i64,
    y_size: usize,
    min_quart_x: i32,
    min_quart_y: i32,
    min_quart_z: i32,
}

#[derive(Default)]
struct SectionOffsets {
    layers: [[[[f64; 3]; SIZE]; SIZE]; SIZE],
    end_y: usize,
}

impl CachedChunkBiomeResolver {
    #[must_use]
    pub fn new(
        chunk: &ChunkData,
        loaded_chunks: &DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>,
        biome_zoom_seed: i64,
    ) -> Self {
        Self::from_neighbours(chunk, biome_zoom_seed, |pos| {
            loaded_chunks.get(&pos).map(|entry| entry.value().clone())
        })
    }

    /// Reads each of the eight neighbours once in ascending X then Z order.
    /// Missing samples come from the nearest edge of the centre chunk.
    #[must_use]
    pub fn from_neighbours(
        chunk: &ChunkData,
        biome_zoom_seed: i64,
        mut neighbour: impl FnMut(Vector2<i32>) -> Option<SyncChunk>,
    ) -> Self {
        let y_size = chunk.section.count * QUART_PER_SECTION + 2 * MARGIN;
        let mut result = Self {
            noise_biomes: vec![0; SIZE * y_size * SIZE].into_boxed_slice(),
            biome_zoom_seed,
            y_size,
            min_quart_x: (chunk.x << 2) - MARGIN as i32,
            min_quart_y: (chunk.section.min_y >> 2) - MARGIN as i32,
            min_quart_z: (chunk.z << 2) - MARGIN as i32,
        };
        result.read_columns(chunk, MARGIN..CELLS, &(MARGIN..CELLS));
        for (dx, xs) in SPANS {
            for (dz, zs) in SPANS {
                if dx == 0 && dz == 0 {
                    continue;
                }
                if let Some(source) = neighbour(Vector2::new(chunk.x + dx, chunk.z + dz)) {
                    result.read_columns(&source, xs.clone(), &zs);
                    continue;
                }
                for x in xs.clone() {
                    for z in zs.clone() {
                        let edge_x = x.clamp(MARGIN, CELLS - 1);
                        let edge_z = z.clamp(MARGIN, CELLS - 1);
                        let edge = Self::index(edge_x, 0, edge_z, y_size);
                        let dest = Self::index(x, 0, z, y_size);
                        result.noise_biomes.copy_within(edge..edge + y_size, dest);
                    }
                }
            }
        }
        result
    }

    /// Bytes retained by the resolver and its noise samples.
    #[must_use]
    pub const fn size(&self) -> usize {
        size_of::<Self>() + self.noise_biomes.len()
    }

    fn read_columns(&mut self, chunk: &ChunkData, xs: Range<usize>, zs: &Range<usize>) {
        let sections = chunk
            .section
            .biome_sections
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let start_y = self.min_quart_y - (chunk.section.min_y >> 2);
        let max_y = (sections.len() * QUART_PER_SECTION).saturating_sub(1) as i32;
        for x in xs {
            let source_x = ((self.min_quart_x + x as i32) & 3) as usize;
            for z in zs.clone() {
                let source_z = ((self.min_quart_z + z as i32) & 3) as usize;
                let start = Self::index(x, 0, z, self.y_size);
                let column = &mut self.noise_biomes[start..start + self.y_size];
                for (y, biome) in column.iter_mut().enumerate() {
                    let rel_y = (start_y + y as i32).clamp(0, max_y) as usize;
                    *biome = sections
                        .get(rel_y >> 2)
                        .map_or(0, |section| section.get(source_x, rel_y & 3, source_z));
                }
            }
        }
    }

    #[must_use]
    pub fn fill_sections(&self) -> Box<[SectionBiomePalette]> {
        let sections = (self.y_size - 2 * MARGIN) / QUART_PER_SECTION;
        let mut offsets = SectionOffsets::default();
        (0..sections)
            .map(|index| self.resolve_section(index, &mut offsets))
            .collect()
    }

    #[must_use]
    pub fn fill_section(&self, section_index: usize) -> SectionBiomePalette {
        self.resolve_section(section_index, &mut SectionOffsets::default())
    }

    fn resolve_section(
        &self,
        section_index: usize,
        offsets: &mut SectionOffsets,
    ) -> SectionBiomePalette {
        let min_quart_y_in_section = section_index * QUART_PER_SECTION + MARGIN;
        let noise_biome = self.noise_biome(1, min_quart_y_in_section, 1);
        if !self.has_several_possible_biomes(min_quart_y_in_section, noise_biome) {
            return SectionBiomePalette::Homogeneous(noise_biome);
        }

        let min_quart_y_below_section = min_quart_y_in_section - 1;
        self.prepare_offsets(offsets, min_quart_y_below_section);
        let mut uniform_cells = [None; CELLS * CELLS * CELLS];
        for quart_x in 0..CELLS {
            for quart_y in 0..CELLS {
                for quart_z in 0..CELLS {
                    uniform_cells[(quart_x * CELLS + quart_y) * CELLS + quart_z] =
                        self.uniform_cell(quart_x, min_quart_y_below_section + quart_y, quart_z);
                }
            }
        }

        let min_x = (self.min_quart_x + MARGIN as i32) << 2;
        let min_y = ((self.min_quart_y + MARGIN as i32) << 2) + (section_index as i32) * 16;
        let min_z = (self.min_quart_z + MARGIN as i32) << 2;
        // Block b of an axis lies in interpolation cell (b + 2) / 4, see
        // getInterpolationCellStart/End.
        SectionBiomePalette::from_fn(|x, y, z| {
            let cell = (((x + 2) >> 2) * CELLS + ((y + 2) >> 2)) * CELLS + ((z + 2) >> 2);
            uniform_cells[cell].unwrap_or_else(|| {
                self.get_biome(
                    offsets,
                    min_x + x as i32,
                    min_y + y as i32,
                    min_z + z as i32,
                )
            })
        })
    }

    fn prepare_offsets(&self, offsets: &mut SectionOffsets, first_y: usize) {
        // Adjacent mixed sections share two layers of corners.
        let shared = offsets.end_y.saturating_sub(first_y);
        offsets.layers.copy_within(SIZE - shared.., 0);
        offsets.end_y = first_y + SIZE;
        for (y, layer) in offsets.layers.iter_mut().enumerate().skip(shared) {
            let quart_y = self.min_quart_y + (first_y + y) as i32;
            for (x, row) in layer.iter_mut().enumerate() {
                for (z, offset) in row.iter_mut().enumerate() {
                    *offset = corner_offset(
                        self.biome_zoom_seed,
                        self.min_quart_x + x as i32,
                        quart_y,
                        self.min_quart_z + z as i32,
                    );
                }
            }
        }
    }

    fn has_several_possible_biomes(&self, min_quart_y_in_section: usize, first: u8) -> bool {
        (0..SIZE).any(|x| {
            (0..SIZE).any(|z| {
                (0..SIZE).any(|y| self.noise_biome(x, min_quart_y_in_section + y - 1, z) != first)
            })
        })
    }

    fn uniform_cell(&self, quart_x: usize, quart_y: usize, quart_z: usize) -> Option<u8> {
        let first = self.noise_biome(quart_x, quart_y, quart_z);
        let uniform = (0..8).all(|corner| {
            self.noise_biome(
                quart_x + ((corner >> 2) & 1),
                quart_y + ((corner >> 1) & 1),
                quart_z + (corner & 1),
            ) == first
        });
        uniform.then_some(first)
    }

    fn get_biome(&self, offsets: &SectionOffsets, x: i32, y: i32, z: i32) -> u8 {
        let abs_x = x - 2;
        let abs_y = y - 2;
        let abs_z = z - 2;
        let parent_x = ((abs_x >> 2) - self.min_quart_x) as usize;
        let parent_y = ((abs_y >> 2) - self.min_quart_y) as usize;
        let parent_z = ((abs_z >> 2) - self.min_quart_z) as usize;
        let fract_x = f64::from(abs_x & 3) / 4.0;
        let fract_y = f64::from(abs_y & 3) / 4.0;
        let fract_z = f64::from(abs_z & 3) / 4.0;

        let layer = parent_y - (offsets.end_y - SIZE);
        let mut min_i = 0;
        let mut min_fiddled_distance = f64::INFINITY;
        for i in 0..8 {
            let x_even = (i & 4) == 0;
            let y_even = (i & 2) == 0;
            let z_even = (i & 1) == 0;
            let fiddle = offsets.layers[layer + usize::from(!y_even)]
                [parent_x + usize::from(!x_even)][parent_z + usize::from(!z_even)];
            // Summed x, y, z here, unlike BiomeManager's z, y, x.
            let next = square_f64(if x_even { fract_x } else { fract_x - 1.0 } + fiddle[0])
                + square_f64(if y_even { fract_y } else { fract_y - 1.0 } + fiddle[1])
                + square_f64(if z_even { fract_z } else { fract_z - 1.0 } + fiddle[2]);
            if min_fiddled_distance > next {
                min_i = i;
                min_fiddled_distance = next;
            }
        }

        self.noise_biome(
            if (min_i & 4) == 0 {
                parent_x
            } else {
                parent_x + 1
            },
            if (min_i & 2) == 0 {
                parent_y
            } else {
                parent_y + 1
            },
            if (min_i & 1) == 0 {
                parent_z
            } else {
                parent_z + 1
            },
        )
    }

    fn noise_biome(&self, quart_x: usize, quart_y: usize, quart_z: usize) -> u8 {
        self.noise_biomes[Self::index(quart_x, quart_y, quart_z, self.y_size)]
    }

    const fn index(quart_x: usize, quart_y: usize, quart_z: usize, y_size: usize) -> usize {
        (quart_x * SIZE + quart_z) * y_size + quart_y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biome::hash_seed;
    use crate::chunk::ChunkSections;

    #[test]
    fn neighbour_lookup_visits_each_source_once_without_holding_a_biome_lock() {
        let centre = ChunkData::empty(-1, 2);
        let west = ChunkData::empty_sync(-2, 2);
        let loaded = DashMap::default();
        loaded.insert(Vector2::new(-2, 2), west.clone());
        let mut visits = Vec::new();
        let inputs = CachedChunkBiomeResolver::from_neighbours(&centre, 47, |pos| {
            assert!(centre.section.biome_sections.try_write().is_ok());
            assert!(west.section.biome_sections.try_write().is_ok());
            visits.push((pos.x, pos.y));
            loaded.get(&pos).map(|entry| entry.value().clone())
        });
        assert_eq!(
            visits,
            [
                (-2, 1),
                (-2, 2),
                (-2, 3),
                (-1, 1),
                (-1, 3),
                (0, 1),
                (0, 2),
                (0, 3)
            ]
        );
        assert_eq!(inputs, CachedChunkBiomeResolver::new(&centre, &loaded, 47));
        west.section.set_relative_biome(3, 0, 1, 200);
        assert_ne!(inputs, CachedChunkBiomeResolver::new(&centre, &loaded, 47));
    }

    #[test]
    fn mixed_sections_match_vanilla_quart_choices_across_a_uniform_gap() {
        let mut centre = ChunkData::empty(-1, -1);
        centre.section = ChunkSections::new(5, -64);
        let east = ChunkData::empty_sync(0, -1);
        let diagonal = ChunkData::empty_sync(0, 0);
        for y in [0, 3, 4, 15, 16, 19] {
            centre.section.set_relative_biome(3, y, 3, 20 + y as u8);
            east.section.set_relative_biome(0, y, 3, 80 + y as u8);
            diagonal.section.set_relative_biome(0, y, 0, 160 + y as u8);
        }
        let loaded = DashMap::default();
        loaded.insert(Vector2::new(0, -1), east);
        loaded.insert(Vector2::new(0, 0), diagonal);
        let seed = hash_seed((-777i64) as u64);
        let inputs = CachedChunkBiomeResolver::new(&centre, &loaded, seed);
        let sections = inputs.fill_sections();
        assert!(matches!(sections[2], SectionBiomePalette::Homogeneous(_)));
        let samples: Vec<(i32, i32, i32, i32, i32, i32)> =
            include_json!("../../../../assets/tests/biome_mixer.json");
        for (x, y, z, qx, qy, qz) in samples {
            if x >= 0 || z >= 0 || y >= 16 {
                continue;
            }
            let expected = loaded.get(&Vector2::new(qx >> 2, qz >> 2)).map_or_else(
                || {
                    centre
                        .section
                        .get_noise_biome_quart(qx.min(-1), qy, qz.min(-1))
                },
                |source| source.section.get_noise_biome_quart(qx, qy, qz),
            );
            let section = &sections[((y + 64) / 16) as usize];
            let actual = section.get((x & 15) as usize, (y & 15) as usize, (z & 15) as usize);
            assert_eq!(Some(actual), expected, "at ({x}, {y}, {z})");
        }
    }
}
