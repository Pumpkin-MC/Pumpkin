use crate::{
    HostResult,
    common::{BlockPos, Position},
    world::{BiomeIndex, BlockEntityVariant},
    world_blocks::{Block, BlockState, to_block, to_block_state},
};
use pumpkin_core::{entity::EntityBase, world::World as CoreWorld};
use pumpkin_data::{BlockId, BlockStateId};
use pumpkin_macros::api;
use pumpkin_util::math::{position::BlockPos as InternalBlockPos, vector2::Vector2};
use pumpkin_world::{
    ProtoChunk,
    chunk::{ChunkData, ChunkHeightmapType, io::Dirtiable},
    generation::{
        generator::{
            GeneratorPhases as InternalGeneratorPhases, OverlayPhases as InternalOverlayPhases,
            PhaseMode as InternalPhaseMode,
        },
        positions::chunk_pos,
    },
};
use ref_cast::RefCast;
use std::sync::{Arc, Mutex, Weak, atomic::Ordering};

pub const API_INTERFACE: &str = "world";

#[api(resource = "world")]
pub type World = Arc<CoreWorld>;
#[api(resource = "world")]
pub type Entity = Arc<dyn EntityBase>;
#[api(resource = "world")]
pub type Chunk = (Arc<CoreWorld>, Weak<ChunkData>);
#[api(resource = "world")]
pub type WorldBorder = Arc<CoreWorld>;
#[api(import = "biomes", name = "biome")]
pub type Biome = BiomeIndex;
#[api(import = "block-entity", mapped)]
pub type BlockEntityType = BlockEntityVariant;
#[api(import = "common", name = "nbt-tree")]
pub type NbtInput = crate::item_stack::NbtInput;
#[api(import = "common", name = "nbt-tree")]
pub type NbtOutput = crate::item_stack::NbtOutput;

/// Controls how a chunk generation stage is executed.
#[api(since = "0.2.1")]
#[derive(Clone, Copy)]
pub enum PhaseMode {
    /// Run vanilla generation directly without invoking the worker.
    Vanilla,
    /// Delegate to the worker, which may optionally call `chunk.run-vanilla()`.
    Custom,
    /// Skip this stage completely.
    Skip,
}

impl From<PhaseMode> for InternalPhaseMode {
    fn from(mode: PhaseMode) -> Self {
        match mode {
            PhaseMode::Vanilla => Self::Vanilla,
            PhaseMode::Custom => Self::Custom,
            PhaseMode::Skip => Self::Skip,
        }
    }
}

/// Phases a worldgen overlay runs in, after the world's base generator.
#[api(flags, since = "0.2.1")]
#[derive(Clone, Copy)]
pub struct OverlayPhases {
    pub biomes: bool,
    pub noise: bool,
    pub surface: bool,
    pub carvers: bool,
    pub features: bool,
}

impl From<OverlayPhases> for InternalOverlayPhases {
    fn from(phases: OverlayPhases) -> Self {
        Self {
            biomes: phases.biomes,
            noise: phases.noise,
            surface: phases.surface,
            carvers: phases.carvers,
            features: phases.features,
        }
    }
}

/// Per-stage routing configuration for a hybrid chunk generator.
#[api(since = "0.2.1")]
#[derive(Clone, Copy)]
pub struct GeneratorPhases {
    pub biomes: PhaseMode,
    pub noise: PhaseMode,
    pub surface: PhaseMode,
    pub carvers: PhaseMode,
    pub features: PhaseMode,
    /// Whether vanilla structure placement runs for this world.
    pub vanilla_structures: bool,
}

impl From<GeneratorPhases> for InternalGeneratorPhases {
    fn from(phases: GeneratorPhases) -> Self {
        Self {
            biomes: phases.biomes.into(),
            noise: phases.noise.into(),
            surface: phases.surface.into(),
            carvers: phases.carvers.into(),
            features: phases.features.into(),
            vanilla_structures: phases.vanilla_structures,
        }
    }
}

/// Generation phase for custom chunk generation.
#[api]
#[derive(Clone, Copy)]
pub enum GenerationPhase {
    Biomes,
    Noise,
    Surface,
    Features,
}

#[derive(Clone)]
pub struct ChunkBuffer {
    pub x: i32,
    pub z: i32,
    pub min_y: i32,
    pub height: u32,
    pub proto_chunk: Arc<Mutex<ProtoChunk>>,
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct ChunkHandle(pub Chunk);

impl<'a> From<&'a Chunk> for &'a ChunkHandle {
    fn from(chunk: &'a Chunk) -> Self {
        ChunkHandle::ref_cast(chunk)
    }
}

impl ChunkHandle {
    fn loaded_data(&self) -> HostResult<Arc<ChunkData>> {
        self.0.1.upgrade().ok_or("Chunk unloaded")
    }
}

#[api(resource = "chunk", mapped)]
impl ChunkHandle {
    /// Gets the chunk's X coordinate.
    pub fn get_x(&self) -> HostResult<i32> {
        Ok(self.loaded_data()?.x)
    }

    /// Gets the chunk's Z coordinate.
    pub fn get_z(&self) -> HostResult<i32> {
        Ok(self.loaded_data()?.z)
    }

    /// Gets the world this chunk belongs to.
    #[must_use]
    pub fn get_world(&self) -> World {
        Arc::clone(&self.0.0)
    }

    /// Returns whether this chunk is currently loaded in memory.
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        self.0.1.upgrade().is_some()
    }

    /// Returns whether this chunk is marked as force-loaded.
    #[must_use]
    pub fn is_force_loaded(&self) -> bool {
        let Some(chunk_data) = self.0.1.upgrade() else {
            return false;
        };
        let pos = Vector2::new(chunk_data.x, chunk_data.z);
        self.0
            .0
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&pos)
    }

    /// Sets whether this chunk is marked as force-loaded.
    pub fn set_force_loaded(&self, forced: bool) -> HostResult<()> {
        let chunk_data = self.loaded_data()?;
        let pos = Vector2::new(chunk_data.x, chunk_data.z);
        let changed = {
            let mut forced_chunks = self
                .0
                .0
                .forced_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if forced {
                forced_chunks.insert(pos)
            } else {
                forced_chunks.remove(&pos)
            }
        };
        if changed {
            let mut loading = self
                .0
                .0
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if forced {
                loading.add_force_ticket(pos);
            } else {
                loading.remove_force_ticket(pos);
            }
            loading.send_change();
            drop(loading);
            self.0.0.update_active_chunks();
        }
        Ok(())
    }

    /// Returns all entities (including players) currently inside this chunk.
    #[must_use]
    pub fn get_entities(&self) -> Vec<Entity> {
        let Some(chunk_data) = self.0.1.upgrade() else {
            return Vec::new();
        };
        let chunk_pos = Vector2::new(chunk_data.x, chunk_data.z);
        let mut entities = Vec::new();
        for player in self.0.0.players.load().iter() {
            if player.living_entity.entity.chunk_pos.load() == chunk_pos {
                entities.push(player.clone() as Entity);
            }
        }
        for entity in self.0.0.entities.load().iter() {
            if entity.get_entity().chunk_pos.load() == chunk_pos {
                entities.push(entity.clone());
            }
        }
        entities
    }

    /// Returns the cumulative number of ticks players have inhabited this chunk.
    pub fn get_inhabited_time(&self) -> HostResult<i64> {
        Ok(self.loaded_data()?.inhabited_time.load(Ordering::Relaxed) as i64)
    }

    /// Sets the cumulative number of ticks players have inhabited this chunk.
    pub fn set_inhabited_time(&self, time: i64) -> HostResult<()> {
        let chunk_data = self.loaded_data()?;
        chunk_data
            .inhabited_time
            .store(time.max(0) as u64, Ordering::Relaxed);
        chunk_data.mark_dirty(true);
        Ok(())
    }

    /// Gets the block state ID at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn get_block_state_id(&self, pos: BlockPos) -> HostResult<u16> {
        let chunk_data = self.loaded_data()?;
        Ok(chunk_data
            .section
            .get_block_absolute_y(pos.x as usize, pos.y, pos.z as usize)
            .unwrap_or(BlockStateId::AIR)
            .as_u16())
    }

    /// Gets detailed block state information at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn get_block_state(&self, pos: BlockPos) -> HostResult<BlockState> {
        let chunk_data = self.loaded_data()?;
        let id = chunk_data
            .section
            .get_block_absolute_y(pos.x as usize, pos.y, pos.z as usize)
            .unwrap_or(BlockStateId::AIR);
        let state = id.to_state();
        let world_pos =
            InternalBlockPos::new(chunk_data.x * 16 + pos.x, pos.y, chunk_data.z * 16 + pos.z);
        Ok(to_block_state(state, Some(&world_pos)))
    }

    /// Sets the block state at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn set_block_state(&self, pos: BlockPos, state: u16) -> HostResult<()> {
        let chunk_data = self.loaded_data()?;
        let state = BlockStateId::new(state).ok_or("Invalid BlockStateId")?;
        let replaced =
            chunk_data.set_block_absolute_y(pos.x as usize, pos.y, pos.z as usize, state);
        if replaced != state {
            chunk_data.mark_dirty(true);
            let absolute_pos =
                InternalBlockPos::new(chunk_data.x * 16 + pos.x, pos.y, chunk_data.z * 16 + pos.z);
            self.0.0.register_block_change(absolute_pos, state);
        }
        Ok(())
    }

    /// Gets the block at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn get_block(&self, pos: BlockPos) -> HostResult<Block> {
        let chunk_data = self.loaded_data()?;
        let id = chunk_data
            .section
            .get_block_absolute_y(pos.x as usize, pos.y, pos.z as usize)
            .unwrap_or(BlockStateId::AIR);
        Ok(to_block(pumpkin_data::Block::from_state_id(id)))
    }

    /// Sets the block at the specified position relative to the chunk using its default state.
    /// X and Z must be in the range [0, 15].
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn set_block(&self, pos: BlockPos, block: Block) -> HostResult<()> {
        let block_id = BlockId::new_or_air(block.id);
        let default_state_id = pumpkin_data::Block::from_id(block_id)
            .default_state
            .id
            .as_u16();
        self.set_block_state(pos, default_state_id)
    }

    /// Sets the block by block ID at the specified position relative to the chunk using its default state.
    /// X and Z must be in the range [0, 15].
    pub fn set_block_by_id(&self, pos: BlockPos, block_id: u16) -> HostResult<()> {
        let id = BlockId::new(block_id).ok_or("Invalid BlockId")?;
        let default_state_id = pumpkin_data::Block::from_id(id).default_state.id.as_u16();
        self.set_block_state(pos, default_state_id)
    }

    /// Gets the biome at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    /// Custom biomes use plains for vanilla-only gameplay and enum lookups.
    pub fn get_biome(&self, pos: BlockPos) -> HostResult<Biome, String> {
        let chunk_data = self.loaded_data().map_err(str::to_owned)?;
        let id = chunk_data
            .section
            .get_rough_biome_absolute_y(pos.x as usize, pos.y, pos.z as usize)
            .unwrap_or(0);
        let biome =
            pumpkin_data::biome::Biome::from_id(id).unwrap_or(&pumpkin_data::biome::Biome::PLAINS);
        BiomeIndex::from_biome(biome)
    }

    /// Returns the actual network ID, including custom biomes, when loaded.
    #[api(since = "0.2.1")]
    #[must_use]
    pub fn get_biome_raw_id(&self, pos: BlockPos) -> Option<u8> {
        self.0.1.upgrade().and_then(|chunk| {
            chunk
                .section
                .get_rough_biome_absolute_y(pos.x as usize, pos.y, pos.z as usize)
        })
    }

    /// Sets the 4x4x4 biome cell containing the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn set_biome(&self, pos: BlockPos, biome: Biome) -> HostResult<(), String> {
        let chunk_data = self.loaded_data().map_err(str::to_owned)?;
        let internal_biome = biome.to_biome()?;
        let y_rel = pos.y - chunk_data.section.min_y;
        if y_rel >= 0 && (0..16).contains(&pos.x) && (0..16).contains(&pos.z) {
            let rel_x = (pos.x as usize >> 2) & 3;
            let rel_y = y_rel as usize >> 2;
            let rel_z = (pos.z as usize >> 2) & 3;
            chunk_data
                .section
                .set_relative_biome(rel_x, rel_y, rel_z, internal_biome.id);
            chunk_data.mark_dirty(true);
        }
        Ok(())
    }

    /// Gets the block entity at the specified position relative to the chunk, if any.
    /// X and Z must be in the range [0, 15].
    pub fn get_block_entity(&self, pos: BlockPos) -> HostResult<Option<BlockEntityType>> {
        let chunk_data = self.loaded_data()?;
        let absolute_pos =
            InternalBlockPos::new(chunk_data.x * 16 + pos.x, pos.y, chunk_data.z * 16 + pos.z);
        Ok(self
            .0
            .0
            .get_block_entity(&absolute_pos)
            .and_then(BlockEntityVariant::from_entity))
    }

    /// Gets the highest non-air block Y coordinate at the specified X and Z relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn get_top_block_y(&self, x: i32, z: i32) -> HostResult<i32> {
        let chunk_data = self.loaded_data()?;
        Ok(chunk_data
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(
                ChunkHeightmapType::WorldSurface,
                x,
                z,
                chunk_data.section.min_y,
            ))
    }

    /// Gets the sky light level at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn get_sky_light(&self, pos: BlockPos) -> HostResult<u8> {
        let chunk_data = self.loaded_data()?;
        let section_index = (pos.y - chunk_data.section.min_y) as usize / 16;
        Ok(chunk_data
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sky_light
            .get(section_index)
            .map_or(0, |c| {
                c.get(pos.x as usize, pos.y as usize % 16, pos.z as usize)
            }))
    }

    /// Gets the block light level at the specified position relative to the chunk.
    /// X and Z must be in the range [0, 15].
    pub fn get_block_light(&self, pos: BlockPos) -> HostResult<u8> {
        let chunk_data = self.loaded_data()?;
        let section_index = (pos.y - chunk_data.section.min_y) as usize / 16;
        Ok(chunk_data
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .block_light
            .get(section_index)
            .map_or(0, |c| {
                c.get(pos.x as usize, pos.y as usize % 16, pos.z as usize)
            }))
    }

    /// Sets a namespaced custom data value on this chunk.
    pub fn set_custom_data(
        &self,
        namespace: &str,
        key: &str,
        value: NbtInput,
    ) -> HostResult<(), String> {
        let chunk_data = self.loaded_data().map_err(str::to_owned)?;
        let tag = value?;
        chunk_data.set_custom_data(namespace, key, tag);
        Ok(())
    }

    /// Returns a namespaced custom data value from this chunk, if set.
    pub fn get_custom_data(&self, namespace: &str, key: &str) -> HostResult<Option<NbtOutput>> {
        let chunk_data = self.loaded_data()?;
        Ok(chunk_data.get_custom_data(namespace, key))
    }

    /// Removes a namespaced custom data value from this chunk.
    pub fn remove_custom_data(&self, namespace: &str, key: &str) -> HostResult<()> {
        let chunk_data = self.loaded_data()?;
        chunk_data.remove_custom_data(namespace, key);
        Ok(())
    }

    /// Returns whether this chunk has a namespaced custom data value.
    pub fn has_custom_data(&self, namespace: &str, key: &str) -> HostResult<bool> {
        let chunk_data = self.loaded_data()?;
        Ok(chunk_data.has_custom_data(namespace, key))
    }
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct WorldBorderHandle(pub WorldBorder);

impl<'a> From<&'a WorldBorder> for &'a WorldBorderHandle {
    fn from(border: &'a WorldBorder) -> Self {
        WorldBorderHandle::ref_cast(border)
    }
}

/// Represents the boundaries of a world.
#[api(resource = "world-border", mapped)]
impl WorldBorderHandle {
    /// Gets the center X coordinate of the border.
    #[must_use]
    pub fn get_center_x(&self) -> f64 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .center_x
    }

    /// Gets the center Z coordinate of the border.
    #[must_use]
    pub fn get_center_z(&self) -> f64 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .center_z
    }

    /// Gets the center position of the border.
    #[must_use]
    pub fn get_center(&self) -> Position {
        let guard = self
            .0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (guard.center_x, 0.0, guard.center_z)
    }

    /// Sets the center coordinates of the border.
    pub fn set_center(&self, x: f64, z: f64) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_center(&self.0, x, z);
    }

    /// Gets the current diameter of the border.
    #[must_use]
    pub fn get_diameter(&self) -> f64 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .new_diameter
    }

    /// Gets the current diameter of the border (alias for get-diameter).
    #[must_use]
    pub fn get_size(&self) -> f64 {
        self.get_diameter()
    }

    /// Sets the diameter of the border, optionally with a speed (in ticks) for lerping.
    pub fn set_diameter(&self, diameter: f64, speed: Option<u64>) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_diameter(&self.0, diameter, speed.map(|s| s as i64));
    }

    /// Sets the size of the border instantly.
    pub fn set_size(&self, size: f64) {
        self.set_diameter(size, None);
    }

    /// Sets the size of the border with a transition duration in seconds.
    pub fn set_size_transition(&self, new_size: f64, time_seconds: u64) {
        let speed_ticks = time_seconds.saturating_mul(20);
        self.set_diameter(new_size, Some(speed_ticks));
    }

    /// Gets the target diameter when lerping/transitioning.
    #[must_use]
    pub fn get_target_diameter(&self) -> f64 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .new_diameter
    }

    /// Gets the target transition duration/speed in ticks.
    #[must_use]
    pub fn get_target_speed(&self) -> i64 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .speed
    }

    /// Gets the distance from the border where warning effects start (in blocks).
    #[must_use]
    pub fn get_warning_distance(&self) -> i32 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .warning_blocks
    }

    /// Sets the warning distance (in blocks).
    pub fn set_warning_distance(&self, distance: i32) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_warning_distance(&self.0, distance);
    }

    /// Gets the time before a player hitting the border is warned (in seconds).
    #[must_use]
    pub fn get_warning_delay(&self) -> i32 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .warning_time
    }

    /// Sets the warning delay (in seconds).
    pub fn set_warning_delay(&self, delay: i32) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_warning_delay(&self.0, delay);
    }

    /// Gets the warning time (alias for get-warning-delay).
    #[must_use]
    pub fn get_warning_time(&self) -> i32 {
        self.get_warning_delay()
    }

    /// Sets the warning time (alias for set-warning-delay).
    pub fn set_warning_time(&self, time: i32) {
        self.set_warning_delay(time);
    }

    /// Gets the safe damage buffer distance outside the border (in blocks).
    #[must_use]
    pub fn get_damage_buffer(&self) -> f64 {
        f64::from(
            self.0
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .buffer,
        )
    }

    /// Sets the safe damage buffer distance outside the border (in blocks).
    pub fn set_damage_buffer(&self, buffer: f64) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_damage_buffer(buffer as f32);
    }

    /// Gets the damage amount inflicted per block per second when outside the buffer.
    #[must_use]
    pub fn get_damage_amount(&self) -> f64 {
        f64::from(
            self.0
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .damage_per_block,
        )
    }

    /// Sets the damage amount inflicted per block per second when outside the buffer.
    pub fn set_damage_amount(&self, damage: f64) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_damage_per_block(damage as f32);
    }

    /// Returns whether the specified coordinates are within the border.
    #[must_use]
    pub fn contains(&self, x: f64, z: f64) -> bool {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(x, z)
    }

    /// Returns whether the specified position is within the border.
    #[must_use]
    pub fn contains_pos(&self, pos: Position) -> bool {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(pos.0, pos.2)
    }

    /// Gets the portal teleport boundary / max center coordinate of the border.
    #[must_use]
    pub fn get_max_center_coordinate(&self) -> i32 {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .portal_teleport_boundary
    }

    /// Sets the portal teleport boundary / max center coordinate of the border.
    pub fn set_max_center_coordinate(&self, max: i32) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .portal_teleport_boundary = max;
    }

    /// Resets the world border to vanilla default settings.
    pub fn reset(&self) {
        self.0
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset(&self.0);
    }
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct ChunkBufferHandle(pub ChunkBuffer);

impl<'a> From<&'a ChunkBuffer> for &'a ChunkBufferHandle {
    fn from(buffer: &'a ChunkBuffer) -> Self {
        ChunkBufferHandle::ref_cast(buffer)
    }
}

/// Mutable chunk buffer representing a 16x16 column during custom world generation.
#[api(resource = "chunk-buffer", mapped)]
impl ChunkBufferHandle {
    /// Returns the chunk X coordinate.
    #[must_use]
    pub const fn get_x(&self) -> i32 {
        self.0.x
    }

    /// Returns the chunk Z coordinate.
    #[must_use]
    pub const fn get_z(&self) -> i32 {
        self.0.z
    }

    /// Returns the minimum Y coordinate for this world.
    #[must_use]
    pub const fn get_min_y(&self) -> i32 {
        self.0.min_y
    }

    /// Returns the height of the chunk in blocks.
    #[must_use]
    pub const fn get_height(&self) -> u32 {
        self.0.height
    }

    /// Sets the block state ID at local coordinates (0..16, y, 0..16).
    pub fn set_block_state_id(&self, x: u8, y: i32, z: u8, state_id: u16) {
        if x < 16 && z < 16 {
            let world_x = chunk_pos::start_block_x(self.0.x) + i32::from(x);
            let world_z = chunk_pos::start_block_z(self.0.z) + i32::from(z);
            let mut proto = self
                .0
                .proto_chunk
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let block_state = pumpkin_data::BlockState::from_id(
                BlockStateId::new(state_id).unwrap_or(BlockStateId::AIR),
            );
            proto.set_block_state(world_x, y, world_z, block_state);
        }
    }

    /// Gets the block state ID at local coordinates (0..16, y, 0..16).
    #[must_use]
    pub fn get_block_state_id(&self, x: u8, y: i32, z: u8) -> u16 {
        if x < 16 && z < 16 {
            let proto = self
                .0
                .proto_chunk
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let local_y = y - i32::from(proto.bottom_y());
            if local_y >= 0 && local_y < i32::from(proto.height()) {
                return proto
                    .get_block_state_raw(i32::from(x), local_y, i32::from(z))
                    .as_u16();
            }
        }
        0
    }

    /// Fills an entire horizontal 16x16 layer at the given Y level with a block state ID.
    pub fn fill_layer(&self, y: i32, state_id: u16) {
        let start_x = chunk_pos::start_block_x(self.0.x);
        let start_z = chunk_pos::start_block_z(self.0.z);
        let block_state = pumpkin_data::BlockState::from_id(
            BlockStateId::new(state_id).unwrap_or(BlockStateId::AIR),
        );
        let mut proto = self
            .0
            .proto_chunk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for x in 0..16 {
            for z in 0..16 {
                proto.set_block_state(start_x + x, y, start_z + z, block_state);
            }
        }
    }

    /// Fills a vertical column from min-y to max-y at local (x, z) with a block state ID.
    pub fn fill_range(&self, x: u8, min_y: i32, max_y: i32, z: u8, state_id: u16) {
        if x < 16 && z < 16 {
            let world_x = chunk_pos::start_block_x(self.0.x) + i32::from(x);
            let world_z = chunk_pos::start_block_z(self.0.z) + i32::from(z);
            let block_state = pumpkin_data::BlockState::from_id(
                BlockStateId::new(state_id).unwrap_or(BlockStateId::AIR),
            );
            let mut proto = self
                .0
                .proto_chunk
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for y in min_y..=max_y {
                proto.set_block_state(world_x, y, world_z, block_state);
            }
        }
    }

    /// Fills a 3D cuboid with a block state ID.
    #[expect(clippy::too_many_arguments, reason = "matches WIT signature")]
    pub fn fill_cuboid(
        &self,
        min_x: u8,
        min_y: i32,
        min_z: u8,
        max_x: u8,
        max_y: i32,
        max_z: u8,
        state_id: u16,
    ) {
        let start_x = chunk_pos::start_block_x(self.0.x);
        let start_z = chunk_pos::start_block_z(self.0.z);
        let block_state = pumpkin_data::BlockState::from_id(
            BlockStateId::new(state_id).unwrap_or(BlockStateId::AIR),
        );
        let mut proto = self
            .0
            .proto_chunk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let max_x = max_x.min(15);
        let max_z = max_z.min(15);
        for x in min_x..=max_x {
            for y in min_y..=max_y {
                for z in min_z..=max_z {
                    proto.set_block_state(
                        start_x + i32::from(x),
                        y,
                        start_z + i32::from(z),
                        block_state,
                    );
                }
            }
        }
    }

    /// Sets the biome at local coordinates (0..16, y, 0..16).
    pub fn set_biome(&self, x: u8, y: i32, z: u8, biome: Biome) {
        if x < 16 && z < 16 {
            let biome_id = biome.raw_index();
            let mut proto = self
                .0
                .proto_chunk
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let biome_x = i32::from(x) / 4;
            let biome_z = i32::from(z) / 4;
            let biome_y = (y - i32::from(proto.bottom_y())) / 4;
            if biome_y >= 0 && (biome_y as usize) < (usize::from(proto.height()) / 4) {
                let index = proto.local_biome_pos_to_biome_index(biome_x, biome_y, biome_z);
                if index < proto.flat_biome_map.len() {
                    proto.flat_biome_map[index] = biome_id;
                }
            }
        }
    }

    /// Fills the entire chunk with the given biome.
    pub fn fill_biome(&self, biome: Biome) {
        let biome_id = biome.raw_index();
        let mut proto = self
            .0
            .proto_chunk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        proto.flat_biome_map.fill(biome_id);
    }
}
