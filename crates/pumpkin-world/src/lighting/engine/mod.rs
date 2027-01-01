//! Worldgen light pass. Runtime restitch is [`crate::lighting::DynamicLightEngine`].

use crate::chunk::ChunkData;
use crate::chunk::format::LightContainer;
use crate::chunk_system::Chunk;
use crate::chunk_system::generation_cache::Cache;
use crate::generation::height_limit::HeightLimitView;
use crate::generation::proto_chunk::GenerationCache;
use crate::lighting::chunk_access::{ChunkCursor, VerticalInChunk, vertical_in};
use crate::lighting::occlusion;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::{BlockDirection, BlockState, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

pub use crate::lighting::provider::{BlockLightProvider, LightProvider, SkyLightProvider};

mod block;
mod sky;
#[cfg(test)]
mod tests;

/// `false` when the section is absent and the write cannot land.
#[inline]
fn set_light_in(
    sections: &mut [LightContainer],
    idx: usize,
    lx: usize,
    ly: usize,
    lz: usize,
    level: u8,
) -> bool {
    sections.get_mut(idx).is_some_and(|s| {
        s.set(lx, ly, lz, level);
        true
    })
}

/// Stored sky light of one cell in the cache, for `GenerationCache::get_sky_light_level`.
///
/// Vanilla `WorldGenRegion` reads the level's `SkyLightSectionStorage.getLightValue`: 15
/// above the world and in a section without data. Outside the cache 0.
#[must_use]
pub fn cache_sky_light(cache: &Cache, pos: &BlockPos) -> u8 {
    cache_light::<SkyLightProvider>(cache, pos, ChunkCursor::sky_light_at)
}

/// Stored block light of one cell in the cache, for `GenerationCache::get_block_light_level`.
///
/// Vanilla `BlockLightSectionStorage.getLightValue`: 0 in a section without data.
#[must_use]
pub fn cache_block_light(cache: &Cache, pos: &BlockPos) -> u8 {
    cache_light::<BlockLightProvider>(cache, pos, |chunk, cell| {
        ChunkCursor::block_light_at(chunk, cell).unwrap_or(0)
    })
}

/// Level chunks read like the runtime cursor, proto chunks like the flood.
fn cache_light<P: LightProvider>(
    cache: &Cache,
    pos: &BlockPos,
    level_light: fn(&ChunkData, VerticalInChunk) -> u8,
) -> u8 {
    let (chunk_pos, relative) = pos.chunk_and_chunk_relative_position();
    let rel_x = chunk_pos.x - cache.x;
    let rel_z = chunk_pos.y - cache.z;
    if rel_x < 0 || rel_z < 0 || rel_x >= cache.size || rel_z >= cache.size {
        return 0;
    }
    match &cache.chunks[(rel_x * cache.size + rel_z) as usize] {
        Chunk::Level(chunk) => level_light(chunk, vertical_in(chunk, &relative)),
        Chunk::Proto(chunk) => proto_light::<P>(chunk, pos),
    }
}

/// Stored light of one cell in a proto chunk: 0 outside its column and below the world,
/// [`LightProvider::PROTO_MISSING`] above it.
#[must_use]
pub fn proto_light<P: LightProvider>(chunk: &crate::ProtoChunk, pos: &BlockPos) -> u8 {
    let (chunk_pos, relative) = pos.chunk_and_chunk_relative_position();
    if chunk_pos.x != chunk.x || chunk_pos.y != chunk.z {
        return 0;
    }
    let Ok(rel_y) = usize::try_from(pos.0.y - i32::from(chunk.bottom_y())) else {
        return 0;
    };
    P::get_light_proto(
        chunk,
        rel_y / 16,
        relative.x as usize,
        rel_y % 16,
        relative.z as usize,
    )
}

/// One block of the flood: where it sits in the world and in its chunk's sections.
#[derive(Clone, Copy)]
struct LightCell {
    y: i32,
    min_y: i32,
    section_idx: usize,
    local_x: usize,
    local_y: usize,
    local_z: usize,
}

impl LightCell {
    /// Y relative to the chunk bottom, as `ProtoChunk` indexes it.
    #[inline]
    const fn rel_y(self) -> i32 {
        self.y - self.min_y
    }
}

/// The popped cell, positioned in the world and in the cache so a step can be taken from it.
#[derive(Clone, Copy)]
struct Source {
    x: i32,
    y: i32,
    z: i32,
    rel_x: i32,
    rel_z: i32,
    local_x: usize,
    local_z: usize,
    chunk_idx: usize,
}

/// One neighbour of a [`Source`], already resolved to its chunk in the cache.
#[derive(Clone, Copy)]
struct Neighbor {
    x: i32,
    y: i32,
    z: i32,
    chunk_idx: usize,
}

impl Source {
    /// One step, or `None` when it leaves the cache. Only the stepped axis is tested.
    #[inline]
    const fn step(self, dir: BlockDirection, bounds: CacheBounds) -> Option<Neighbor> {
        match dir {
            BlockDirection::Down => {
                if self.y == bounds.min_y {
                    return None;
                }
                Some(Neighbor {
                    x: self.x,
                    y: self.y - 1,
                    z: self.z,
                    chunk_idx: self.chunk_idx,
                })
            }
            BlockDirection::Up => {
                if self.y + 1 >= bounds.max_y {
                    return None;
                }
                Some(Neighbor {
                    x: self.x,
                    y: self.y + 1,
                    z: self.z,
                    chunk_idx: self.chunk_idx,
                })
            }
            BlockDirection::North if self.local_z == 0 => {
                if self.rel_z == 0 {
                    return None;
                }
                Some(Neighbor {
                    x: self.x,
                    y: self.y,
                    z: self.z - 1,
                    chunk_idx: self.chunk_idx - 1,
                })
            }
            BlockDirection::North => Some(Neighbor {
                x: self.x,
                y: self.y,
                z: self.z - 1,
                chunk_idx: self.chunk_idx,
            }),
            BlockDirection::South if self.local_z == 15 => {
                if self.rel_z + 1 >= bounds.size {
                    return None;
                }
                Some(Neighbor {
                    x: self.x,
                    y: self.y,
                    z: self.z + 1,
                    chunk_idx: self.chunk_idx + 1,
                })
            }
            BlockDirection::South => Some(Neighbor {
                x: self.x,
                y: self.y,
                z: self.z + 1,
                chunk_idx: self.chunk_idx,
            }),
            BlockDirection::West if self.local_x == 0 => {
                if self.rel_x == 0 {
                    return None;
                }
                Some(Neighbor {
                    x: self.x - 1,
                    y: self.y,
                    z: self.z,
                    chunk_idx: self.chunk_idx - bounds.size as usize,
                })
            }
            BlockDirection::West => Some(Neighbor {
                x: self.x - 1,
                y: self.y,
                z: self.z,
                chunk_idx: self.chunk_idx,
            }),
            BlockDirection::East if self.local_x == 15 => {
                if self.rel_x + 1 >= bounds.size {
                    return None;
                }
                Some(Neighbor {
                    x: self.x + 1,
                    y: self.y,
                    z: self.z,
                    chunk_idx: self.chunk_idx + bounds.size as usize,
                })
            }
            BlockDirection::East => Some(Neighbor {
                x: self.x + 1,
                y: self.y,
                z: self.z,
                chunk_idx: self.chunk_idx,
            }),
        }
    }
}

/// The 3x3 cache's extent, constant for one [`LightPropagator::propagate`] drain.
#[derive(Clone, Copy)]
struct CacheBounds {
    min_y: i32,
    max_y: i32,
    size: i32,
}

#[derive(Clone, Copy)]
pub struct PropagationEntry {
    x: i32,
    z: i32,
    y: i16,
    skip_direction: Option<BlockDirection>,
}

impl PropagationEntry {
    #[inline]
    const fn new(pos: BlockPos, skip_direction: Option<BlockDirection>) -> Self {
        Self {
            x: pos.0.x,
            z: pos.0.z,
            y: pos.0.y as i16,
            skip_direction,
        }
    }
}

pub struct LightPropagator<P: LightProvider> {
    /// Level-bucketed queues for light levels 2..=15 (index `level - 2`).
    buckets: [Vec<PropagationEntry>; 14],
    non_empty_mask: u16,
    _marker: std::marker::PhantomData<P>,
}

impl<P: LightProvider> LightPropagator<P> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: std::array::from_fn(|_| Vec::with_capacity(512)),
            non_empty_mask: 0,
            _marker: std::marker::PhantomData,
        }
    }

    pub fn clear(&mut self) {
        if self.non_empty_mask != 0 {
            for bucket in &mut self.buckets {
                bucket.clear();
            }
            self.non_empty_mask = 0;
        }
    }

    #[inline]
    pub(crate) fn push(
        &mut self,
        pos: BlockPos,
        level: u8,
        skip_direction: Option<BlockDirection>,
    ) {
        if !(2..=15).contains(&level) {
            return;
        }
        let idx = (level - 2) as usize;
        self.buckets[idx].push(PropagationEntry::new(pos, skip_direction));
        self.non_empty_mask |= 1u16 << idx;
    }

    #[inline]
    fn pop_highest(&mut self) -> Option<(PropagationEntry, u8)> {
        if self.non_empty_mask == 0 {
            return None;
        }
        let idx = 15 - self.non_empty_mask.leading_zeros() as usize;
        let bucket = &mut self.buckets[idx];
        let entry = bucket.pop()?;
        if bucket.is_empty() {
            self.non_empty_mask &= !(1u16 << idx);
        }
        Some((entry, idx as u8 + 2))
    }

    fn neighbor_state(chunk: &Chunk, cell: LightCell) -> BlockStateId {
        match chunk {
            Chunk::Proto(c) => {
                c.get_block_state_raw(cell.local_x as i32, cell.rel_y(), cell.local_z as i32)
            }
            Chunk::Level(lvl) => lvl
                .section
                .get_block_absolute_y(cell.local_x, cell.y, cell.local_z)
                .unwrap_or(BlockStateId::AIR),
        }
    }

    /// `max_possible`, `shapeOccludes`, raise.
    fn try_raise(
        chunk: &mut Chunk,
        from_id: BlockStateId,
        dir: BlockDirection,
        current_light: u8,
        cell: LightCell,
    ) -> Option<u8> {
        match chunk {
            Chunk::Proto(c) => {
                let stored = P::get_light_proto(
                    c,
                    cell.section_idx,
                    cell.local_x,
                    cell.local_y,
                    cell.local_z,
                );
                let new_level = P::raised_level(stored, current_light, from_id, dir, || {
                    c.get_block_state_raw(cell.local_x as i32, cell.rel_y(), cell.local_z as i32)
                })?;
                set_light_in(
                    P::proto_sections_mut(c),
                    cell.section_idx,
                    cell.local_x,
                    cell.local_y,
                    cell.local_z,
                    new_level,
                )
                .then_some(new_level)
            }
            Chunk::Level(lvl) => ChunkCursor::raise_light::<P>(
                lvl,
                VerticalInChunk::Inside {
                    section_index: cell.section_idx,
                    y_in_section: cell.local_y,
                    local_x: cell.local_x,
                    local_z: cell.local_z,
                },
                from_id,
                dir,
                current_light,
            ),
        }
    }

    pub fn propagate(&mut self, cache: &mut Cache) {
        self.propagate_inner(cache, None);
    }

    /// When `skip_unlit_except` is `Some(center_idx)`, propagation never writes into unlit
    /// neighbour chunks. Those chunks will pull boundary light when their own pass runs.
    pub(crate) fn propagate_inner(&mut self, cache: &mut Cache, skip_unlit_except: Option<usize>) {
        let cache_x = cache.x;
        let cache_z = cache.z;
        let cache_size = cache.size;
        let min_y = cache.bottom_y() as i32;
        let max_y = min_y + cache.height() as i32;
        let bounds = CacheBounds {
            min_y,
            max_y,
            size: cache_size,
        };

        while let Some((entry, current_light)) = self.pop_highest() {
            let px = entry.x;
            let py = i32::from(entry.y);
            let pz = entry.z;
            let rel_x = (px >> 4) - cache_x;
            let rel_z = (pz >> 4) - cache_z;
            if py < min_y
                || py >= max_y
                || rel_x < 0
                || rel_x >= cache_size
                || rel_z < 0
                || rel_z >= cache_size
            {
                continue;
            }
            let local_x = (px & 15) as usize;
            let local_y = (py & 15) as usize;
            let local_z = (pz & 15) as usize;
            let chunk_idx = (rel_x * cache_size + rel_z) as usize;
            let from_id = Self::neighbor_state(
                &cache.chunks[chunk_idx],
                LightCell {
                    y: py,
                    min_y,
                    section_idx: ((py - min_y) >> 4) as usize,
                    local_x,
                    local_y,
                    local_z,
                },
            );
            let source = Source {
                x: px,
                y: py,
                z: pz,
                rel_x,
                rel_z,
                local_x,
                local_z,
                chunk_idx,
            };

            for dir in BlockDirection::all() {
                if entry.skip_direction == Some(dir) {
                    continue;
                }

                let Some(neighbor) = source.step(dir, bounds) else {
                    continue;
                };

                if let Some(center_idx) = skip_unlit_except
                    && neighbor.chunk_idx != center_idx
                    && !cache.chunks[neighbor.chunk_idx].is_lit()
                {
                    continue;
                }

                let cell = LightCell {
                    y: neighbor.y,
                    min_y,
                    section_idx: ((neighbor.y - min_y) >> 4) as usize,
                    local_x: (neighbor.x & 15) as usize,
                    local_y: (neighbor.y & 15) as usize,
                    local_z: (neighbor.z & 15) as usize,
                };

                // Relaxation: levels only rise, no visited set.
                if let Some(new_level) = Self::try_raise(
                    &mut cache.chunks[neighbor.chunk_idx],
                    from_id,
                    dir,
                    current_light,
                    cell,
                ) && new_level > 1
                {
                    self.push(
                        BlockPos(Vector3::new(neighbor.x, neighbor.y, neighbor.z)),
                        new_level,
                        Some(dir.opposite()),
                    );
                }
            }
        }
    }
}

pub type BlockLightPropagator = LightPropagator<BlockLightProvider>;
pub type SkyLightPropagator = LightPropagator<SkyLightProvider>;

impl<P: LightProvider> Default for LightPropagator<P> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct LightEngine {
    block_light: BlockLightPropagator,
    sky_light: SkyLightPropagator,
}

impl LightEngine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            block_light: BlockLightPropagator::new(),
            sky_light: SkyLightPropagator::new(),
        }
    }

    /// Worldgen pass. Runtime restitch is `DynamicLightEngine`.
    pub fn initialize_light(
        &mut self,
        cache: &mut Cache,
        config: &LightingEngineConfig,
        has_skylight: bool,
    ) {
        if *config != LightingEngineConfig::Default {
            return;
        }

        let should_skip = {
            let center_chunk = cache.get_center_chunk();
            center_chunk.stage >= crate::chunk_system::chunk_state::StagedChunkEnum::Lighting
        };
        if should_skip {
            return;
        }

        if has_skylight {
            self.sky_light.convert_light(cache);
        } else {
            for section in &mut cache.get_center_chunk_mut().light.sky_light {
                *section = LightContainer::new_empty(0);
            }
        }
        self.block_light.propagate_light(cache);

        self.block_light.clear();
        self.sky_light.clear();

        // After carvers/features. Empty(0) already covers below-cut.
        let center = cache.get_center_chunk_mut();
        center.sky_light_height = crate::lighting::SkyLightHeight::compute_from_proto(center).raw();
    }

    /// Whether a block change can move any light. Vanilla
    /// `LightEngine.hasDifferentLightProperties`.
    #[inline]
    #[must_use]
    pub fn has_different_light_properties(old_state: &BlockState, new_state: &BlockState) -> bool {
        if std::ptr::eq(old_state, new_state) || old_state.id == new_state.id {
            return false;
        }

        // Vanilla: opacity, emission, or either uses shape occlusion (stair rotate, etc.).
        old_state.opacity != new_state.opacity
            || old_state.luminance != new_state.luminance
            || occlusion::uses_shape_for_light_occlusion(old_state)
            || occlusion::uses_shape_for_light_occlusion(new_state)
    }

    /// Light lost moving from one block into another. Vanilla
    /// `LightEngine.getLightDampeningInto`, which returns 16 -- fully blocking -- when the
    /// merged face shapes occlude. Full cubes have an empty shape there, so only shaped blocks
    /// like slabs, stairs or snow can return 16; a cube is left to `simple_opacity`.
    #[inline]
    #[must_use]
    pub fn get_light_dampening_into(
        from_state: &BlockState,
        to_state: &BlockState,
        direction: BlockDirection,
        simple_opacity: u8,
    ) -> u8 {
        if occlusion::shape_occludes(from_state.id, to_state.id, direction) {
            16
        } else {
            simple_opacity
        }
    }
}
impl Default for LightEngine {
    fn default() -> Self {
        Self::new()
    }
}
