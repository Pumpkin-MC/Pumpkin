use std::sync::Arc;

use pumpkin_data::{
    Block, BlockState, BlockStateId,
    biome::Biome,
    block_properties::is_air,
    fluid::{Fluid, FluidState},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{
    HeightMap,
    math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
};
use pumpkin_world::{
    ProtoChunk,
    chunk::{CHUNK_WIDTH, ChunkData, ChunkHeightmapType, io::Dirtiable},
    generation::{
        blender::blending_data::BlendingData, height_limit::HeightLimitView,
        proto_chunk::GenerationCache,
    },
    world::{BlockAccessor, BlockFlags},
};
use rustc_hash::FxHashMap;

use crate::block::{OnScheduledTickArgs, entities::block_entity_from_nbt};
use crate::world::World;

impl World {
    pub(in crate::world) fn post_process_generation(self: &Arc<Self>, chunk: &Arc<ChunkData>) {
        let data = || {
            chunk
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if !data().child_tags.contains_key(ProtoChunk::POST_PROCESSING) {
            return;
        }
        // Neighbor load notices retry the owner. Never treat missing terrain as air.
        let _hold = self.level.hold_unloads();
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        let (x, z) = (chunk.x << 4, chunk.z << 4);
        if !self.has_chunks_at(x - 1, z - 1, x + CHUNK_WIDTH as i32, z + CHUNK_WIDTH as i32) {
            return;
        }
        // Keep the queue visible to saves while only one caller runs the callbacks.
        let Some(_owner) = self.level.reserve_vein_owner(chunk) else {
            self.generation_retries.push(chunk_pos);
            return;
        };
        let Some(mut positions) = data()
            .get_long_array(ProtoChunk::POST_PROCESSING)
            .map(<[_]>::to_vec)
        else {
            return;
        };
        // LevelChunk visits sections from bottom to top, retaining insertion order within each.
        positions.sort_by_key(|&packed| BlockPos::from_i64(packed).0.y >> 4);
        positions.retain(|&packed| {
            let pos = BlockPos::from_i64(packed);
            pos.chunk_position() == chunk_pos
                && self.is_in_build_limit(pos)
                && !self.post_process_block(pos)
        });
        if positions.is_empty() {
            data().child_tags.remove(ProtoChunk::POST_PROCESSING);
        } else {
            data().put(ProtoChunk::POST_PROCESSING, NbtTag::LongArray(positions));
            self.generation_retries.push(chunk_pos);
        }
        chunk.mark_dirty(true);
    }

    /// Retry only when a competing write invalidated the shape decision.
    fn post_process_block(self: &Arc<Self>, pos: BlockPos) -> bool {
        let (block, state_id) = self.get_block_and_state_id(&pos);
        let (fluid, state) = Fluid::fluid_state_of(state_id);
        if !state.is_empty
            && let Some(handler) = self.block_registry.get_pumpkin_fluid(fluid.id)
        {
            handler.on_scheduled_tick(self, fluid, &pos);
        }
        if !state.is_empty && Fluid::from_state_id(state_id).is_some() {
            if let Some(handler) = self.block_registry.get_pumpkin_block(block.id) {
                handler.on_scheduled_tick(OnScheduledTickArgs {
                    world: self,
                    block,
                    state_id,
                    position: &pos,
                });
            }
        } else {
            let updated = self.update_from_neighbor_shapes(state_id, &pos);
            if updated == state_id {
                return true;
            }
            let flags = BlockFlags::NOTIFY_LISTENERS
                | BlockFlags::UPDATE_KNOWN_SHAPE
                | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
            if is_air(updated) {
                // LevelChunk normally replaces the block without dropping items.
                match self.shape_destroy_drops(&pos, block, false) {
                    None => return true,
                    Some(true) => {
                        return self
                            .break_block_if_state(&pos, state_id, flags, None)
                            .is_some();
                    }
                    Some(false) => {}
                }
            }
            return self
                .set_block_state_if(&pos, updated, flags, |current| current == state_id)
                .is_some();
        }
        true
    }
}

pub struct WorldGenerationCache {
    world: Arc<World>,
    center: ProtoChunk,
    pending: Vec<(BlockPos, BlockStateId)>,
    overlay: FxHashMap<BlockPos, BlockStateId>,
    block_entities: Vec<NbtCompound>,
}

impl WorldGenerationCache {
    #[must_use]
    pub fn new(world: Arc<World>, pos: &BlockPos) -> Self {
        let generator = world.level.world_gen.load();
        let center = ProtoChunk::new(pos.0.x >> 4, pos.0.z >> 4, &generator);
        Self {
            world,
            center,
            pending: Vec::new(),
            overlay: FxHashMap::default(),
            block_entities: Vec::new(),
        }
    }

    fn read(&self, pos: &BlockPos) -> BlockStateId {
        self.overlay
            .get(pos)
            .copied()
            .unwrap_or_else(|| self.world.get_block_state_id(pos))
    }

    fn heightmap(&self, heightmap: ChunkHeightmapType, x: i32, z: i32) -> i32 {
        let min_y = self.world.dimension.min_y;
        self.world
            .level
            .loaded_chunks
            .get(&Vector2::new(x >> 4, z >> 4))
            .map_or(min_y, |chunk| {
                chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(heightmap, x & 15, z & 15, min_y)
                    + 1
            })
    }

    pub fn apply(self) {
        self.apply_while(|| true);
    }

    pub(in crate::world) fn apply_while(self, current: impl Fn() -> bool) {
        for (pos, state_id) in self.pending {
            if !current() {
                return;
            }
            self.world
                .set_block_state(&pos, state_id, BlockFlags::NOTIFY_ALL);
        }
        for tick in self.center.block_ticks {
            if !current() {
                return;
            }
            self.world
                .schedule_block_tick(tick.value, tick.position, 0, tick.priority);
        }
        for nbt in self.block_entities {
            if !current() {
                return;
            }
            if let Some(block_entity) = block_entity_from_nbt(&nbt) {
                self.world.add_block_entity(block_entity);
            }
        }
    }
}

impl HeightLimitView for WorldGenerationCache {
    fn height(&self) -> u16 {
        self.world.dimension.height as u16
    }

    fn bottom_y(&self) -> i8 {
        self.world.dimension.min_y as i8
    }
}

impl BlockAccessor for WorldGenerationCache {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        Block::from_state_id(self.read(position))
    }

    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        BlockState::from_id(self.read(position))
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.read(position)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        BlockState::from_id_with_block(self.read(position))
    }
}

impl GenerationCache for WorldGenerationCache {
    fn get_center_chunk_mut(&mut self) -> &mut ProtoChunk {
        &mut self.center
    }

    fn get_sky_light_level(&self, pos: &BlockPos) -> u8 {
        self.world.get_sky_light_level(pos)
    }

    fn get_block_light_level(&self, pos: &BlockPos) -> u8 {
        self.world.get_block_light_level(pos).unwrap_or(0)
    }

    fn get_center_chunk(&self) -> &ProtoChunk {
        &self.center
    }

    fn get_chunk_mut(&mut self, _chunk_x: i32, _chunk_z: i32) -> Option<&mut ProtoChunk> {
        None
    }

    fn get_chunk(&self, _chunk_x: i32, _chunk_z: i32) -> Option<&ProtoChunk> {
        None
    }

    fn try_get_proto_chunk(&self, _chunk_x: i32, _chunk_z: i32) -> Option<&ProtoChunk> {
        None
    }

    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
        self.read(&BlockPos(*pos))
    }

    fn get_fluid_and_fluid_state(&self, position: &Vector3<i32>) -> (&'static Fluid, FluidState) {
        Fluid::fluid_state_of(self.read(&BlockPos(*position)))
    }

    fn set_block_state(&mut self, pos: &Vector3<i32>, block_state: &BlockState) {
        let position = BlockPos(*pos);
        self.overlay.insert(position, block_state.id);
        self.pending.push((position, block_state.id));
    }

    fn schedule_block_tick(&mut self, pos: BlockPos, block: &'static Block) {
        self.center.schedule_block_tick(pos, block);
    }

    fn add_block_entity(&mut self, pos: &Vector3<i32>, mut nbt: NbtCompound) {
        nbt.put_int("x", pos.x);
        nbt.put_int("y", pos.y);
        nbt.put_int("z", pos.z);
        self.block_entities.push(nbt);
    }

    fn top_motion_blocking_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::MotionBlocking, x, z)
    }

    fn top_motion_blocking_block_no_leaves_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::MotionBlockingNoLeaves, x, z)
    }

    fn get_top_y(&self, heightmap: &HeightMap, x: i32, z: i32) -> i32 {
        match heightmap {
            HeightMap::WorldSurfaceWg
            | HeightMap::WorldSurface
            | HeightMap::OceanFloorWg
            | HeightMap::OceanFloor => self.top_block_height_exclusive(x, z),
            HeightMap::MotionBlocking => self.top_motion_blocking_block_height_exclusive(x, z),
            HeightMap::MotionBlockingNoLeaves => {
                self.top_motion_blocking_block_no_leaves_height_exclusive(x, z)
            }
        }
    }

    fn top_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::WorldSurface, x, z)
    }

    fn ocean_floor_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::WorldSurface, x, z)
    }

    fn is_air(&self, local_pos: &Vector3<i32>) -> bool {
        BlockState::from_id(self.read(&BlockPos(*local_pos))).is_air()
    }

    fn get_biome_for_terrain_gen(&self, x: i32, y: i32, z: i32) -> &'static Biome {
        self.world.get_biome(&BlockPos::new(x, y, z))
    }

    fn get_blending_data(&self, _chunk_x: i32, _chunk_z: i32) -> Option<&BlendingData> {
        None
    }
}
