//! The chunks and block states an explosion reads, cached for its rays and exposure checks.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering::Relaxed},
};

use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::world::BlockAccessor;

use crate::world::World;

/// The loaded chunks around an explosion, looked up once. Its rays and exposure checks read
/// blocks through them instead of finding the chunk in the level for every block.
pub(super) struct ExplosionChunks<'w> {
    world: &'w World,
    min_x: i32,
    min_z: i32,
    width: i32,
    depth: i32,
    chunks: Vec<Option<Arc<ChunkData>>>,
    cache: Option<BlockCache>,
}

/// Block states read during one pass, in a cube around the explosion. Each cell holds the
/// pass stamp in its high half and the state in its low half: a cell from an earlier pass is
/// stale, so starting a pass forgets everything without clearing the cube. A pass is a stretch
/// in which nothing can change a block: the ray march, or one entity's exposure.
struct BlockCache {
    origin: [i32; 3],
    side: i32,
    cells: Vec<AtomicU32>,
    stamp: AtomicU32,
}

impl BlockCache {
    /// Cubes past this side read the chunks directly, rather than allocate a large cube.
    const MAX_SIDE: i32 = 64;

    fn new(center: Vector3<f64>, radius: f64) -> Option<Self> {
        let radius = radius.ceil() as i32;
        let side = 2 * radius + 1;
        if side > Self::MAX_SIDE {
            return None;
        }
        let at = |v: f64| v.floor() as i32 - radius;
        Some(Self {
            origin: [at(center.x), at(center.y), at(center.z)],
            side,
            cells: (0..side * side * side).map(|_| AtomicU32::new(0)).collect(),
            stamp: AtomicU32::new(1),
        })
    }

    fn cell(&self, position: &BlockPos) -> Option<&AtomicU32> {
        let offset = |axis: usize, v: i32| {
            let d = v - self.origin[axis];
            (0..self.side).contains(&d).then_some(d)
        };
        let x = offset(0, position.0.x)?;
        let y = offset(1, position.0.y)?;
        let z = offset(2, position.0.z)?;
        self.cells
            .get(((y * self.side + z) * self.side + x) as usize)
    }

    fn next_pass(&self) {
        let stamp = self.stamp.load(Relaxed) + 1;
        if stamp > u32::from(u16::MAX) {
            for cell in &self.cells {
                cell.store(0, Relaxed);
            }
            self.stamp.store(1, Relaxed);
        } else {
            self.stamp.store(stamp, Relaxed);
        }
    }
}

impl<'w> ExplosionChunks<'w> {
    /// The chunks within `radius` blocks of `center`, horizontally.
    pub(super) fn around(world: &'w World, center: Vector3<f64>, radius: f64) -> Self {
        let chunk_of = |v: f64| (v.floor() as i32) >> 4;
        let (min_x, max_x) = (chunk_of(center.x - radius), chunk_of(center.x + radius));
        let (min_z, max_z) = (chunk_of(center.z - radius), chunk_of(center.z + radius));
        let (width, depth) = (max_x - min_x + 1, max_z - min_z + 1);
        let mut chunks = Vec::with_capacity((width * depth).max(0) as usize);
        for z in min_z..=max_z {
            for x in min_x..=max_x {
                chunks.push(
                    world
                        .level
                        .read_chunk_sync(&Vector2::new(x, z), std::clone::Clone::clone),
                );
            }
        }
        Self {
            world,
            min_x,
            min_z,
            width,
            depth,
            chunks,
            cache: BlockCache::new(center, radius),
        }
    }

    /// Starts a pass: blocks may have changed since the previous one, so none of its reads
    /// are reused.
    pub(super) fn next_pass(&self) {
        if let Some(cache) = &self.cache {
            cache.next_pass();
        }
    }

    /// The block state at `position`, air outside the build limit and in unloaded chunks,
    /// like `World::get_block_state_id`.
    pub(super) fn state_id(&self, position: &BlockPos) -> BlockStateId {
        let Some((cache, cell)) = self
            .cache
            .as_ref()
            .and_then(|cache| Some((cache, cache.cell(position)?)))
        else {
            return self.read_state_id(position);
        };
        let stamp = cache.stamp.load(Relaxed);
        let cached = cell.load(Relaxed);
        if cached >> 16 == stamp {
            return BlockStateId::new_or_air(cached as u16);
        }
        let id = self.read_state_id(position);
        cell.store(stamp << 16 | u32::from(id.as_u16()), Relaxed);
        id
    }

    fn read_state_id(&self, position: &BlockPos) -> BlockStateId {
        if !self.world.is_in_build_limit(*position) {
            return Block::AIR.default_state.id;
        }
        let (chunk, relative) = position.chunk_and_chunk_relative_position();
        let (dx, dz) = (chunk.x - self.min_x, chunk.y - self.min_z);
        if !(0..self.width).contains(&dx) || !(0..self.depth).contains(&dz) {
            return self.world.get_block_state_id(position);
        }
        self.chunks[(dz * self.width + dx) as usize]
            .as_ref()
            .and_then(|chunk| {
                chunk.section.get_block_absolute_y(
                    relative.x as usize,
                    position.0.y,
                    relative.z as usize,
                )
            })
            .unwrap_or(Block::AIR.default_state.id)
    }
}

impl BlockAccessor for ExplosionChunks<'_> {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        Block::from_state_id(self.state_id(position))
    }

    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        BlockState::from_id(self.state_id(position))
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.state_id(position)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        BlockState::from_id_with_block(self.state_id(position))
    }
}
