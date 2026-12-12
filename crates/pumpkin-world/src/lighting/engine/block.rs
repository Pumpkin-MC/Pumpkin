//! Block light seeding for the worldgen pass.

use super::{BlockLightPropagator, PropagationEntry};
use crate::ProtoChunk;
use crate::chunk::ChunkData;
use crate::chunk::format::LightContainer;
use crate::chunk_system::Chunk;
use crate::chunk_system::generation_cache::Cache;
use crate::generation::height_limit::HeightLimitView;
use crate::lighting::luminance_of;
use crate::lighting::section_flags::{self, SectionMask};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

/// One column of the block light seeding scan: where it sits in the world and in its chunk.
#[derive(Clone, Copy)]
struct SeedColumn {
    x: i32,
    z: i32,
    local_x: usize,
    local_z: usize,
    min_y: i32,
    max_y: i32,
    on_rim: bool,
}

impl BlockLightPropagator {
    /// Writes a cell's own emission and queues it when something can still spread from it.
    fn seed_cell(
        &mut self,
        container: &mut LightContainer,
        col: SeedColumn,
        y: i32,
        local_y: usize,
        emission: u8,
    ) {
        let stored = if col.on_rim {
            container.get(col.local_x, local_y, col.local_z)
        } else {
            0
        };
        if emission > stored {
            container.set(col.local_x, local_y, col.local_z, emission);
        }
        let level = emission.max(stored);
        if level > 1 {
            self.queue.push_back(PropagationEntry {
                pos: BlockPos(Vector3::new(col.x, y, col.z)),
                level,
                skip_direction: None,
            });
        }
    }

    fn seed_proto_column(&mut self, chunk: &mut ProtoChunk, seeds: SectionMask, col: SeedColumn) {
        for section_idx in 0..chunk.light.block_light.len() {
            if !seeds.contains(section_idx) {
                continue;
            }
            for local_y in 0..16usize {
                let relative_y = (section_idx * 16 + local_y) as i32;
                let y = col.min_y + relative_y;
                if y >= col.max_y {
                    break;
                }
                let emission = luminance_of(chunk.get_block_state_raw(
                    col.local_x as i32,
                    relative_y,
                    col.local_z as i32,
                ));
                let container = &mut chunk.light.block_light[section_idx];
                self.seed_cell(container, col, y, local_y, emission);
            }
        }
    }

    fn seed_level_column(&mut self, chunk: &ChunkData, seeds: SectionMask, col: SeedColumn) {
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // One sections guard for the whole column instead of one per block.
        chunk.section.with_blocks(|sections| {
            for (section_idx, section) in sections.iter().enumerate() {
                if !seeds.contains(section_idx) {
                    continue;
                }
                let Some(container) = light.block_light.get_mut(section_idx) else {
                    continue;
                };
                for local_y in 0..16usize {
                    let y = col.min_y + (section_idx * 16 + local_y) as i32;
                    if y >= col.max_y {
                        break;
                    }
                    let emission = luminance_of(section.get(col.local_x, local_y, col.local_z));
                    self.seed_cell(container, col, y, local_y, emission);
                }
            }
        });
    }

    pub fn propagate_light(&mut self, cache: &mut Cache) {
        self.clear();

        let min_y = cache.bottom_y() as i32;
        let max_y = min_y + cache.height() as i32;
        let center_x = cache.x + (cache.size / 2);
        let center_z = cache.z + (cache.size / 2);

        let start_x = center_x * 16 - 1;
        let start_z = center_z * 16 - 1;
        let end_x = start_x + 18;
        let end_z = start_z + 18;

        // One mask per chunk, not per column.
        let seeds: Vec<SectionMask> = cache
            .chunks
            .iter()
            .enumerate()
            .map(|(idx, chunk)| {
                let rim = (idx / cache.size as usize) as i32 + cache.x != center_x
                    || (idx % cache.size as usize) as i32 + cache.z != center_z;
                section_flags::block_light_seeds(chunk, rim)
            })
            .collect();

        for z in start_z..end_z {
            let rel_z = (z >> 4) - cache.z;
            let local_z = (z & 15) as usize;

            for x in start_x..end_x {
                let rel_x = (x >> 4) - cache.x;
                if rel_x < 0 || rel_x >= cache.size || rel_z < 0 || rel_z >= cache.size {
                    continue;
                }
                let chunk_idx = (rel_x * cache.size + rel_z) as usize;
                let local_x = (x & 15) as usize;
                let seeds = seeds[chunk_idx];

                let column = SeedColumn {
                    x,
                    z,
                    local_x,
                    local_z,
                    min_y,
                    max_y,
                    // Rim: seed stored light so it can flow in.
                    on_rim: (x >> 4) != center_x || (z >> 4) != center_z,
                };

                match &mut cache.chunks[chunk_idx] {
                    Chunk::Proto(c) => self.seed_proto_column(c, seeds, column),
                    Chunk::Level(lvl) => self.seed_level_column(lvl, seeds, column),
                }
            }
        }

        self.propagate(cache);
    }
}
