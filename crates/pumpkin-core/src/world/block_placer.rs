use std::sync::{Arc, Mutex};

use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::HeightMap;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::ChunkHeightmapType;
use pumpkin_world::generation::structure::template::BlockPlacer;
use pumpkin_world::world::BlockFlags;

use crate::block::entities::BlockEntity;
use crate::world::World;

impl World {
    pub fn clear_synced_block_events_in_box(&self, min: &BlockPos, max: &BlockPos) {
        let mut events = self
            .synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        events.retain(|event| {
            let pos = event.pos;
            pos.0.x < min.0.x
                || pos.0.x >= max.0.x
                || pos.0.y < min.0.y
                || pos.0.y >= max.0.y
                || pos.0.z < min.0.z
                || pos.0.z >= max.0.z
        });
    }
}

struct TemplateUpdates<'a> {
    _unloads: pumpkin_world::level::UnloadHold<'a>,
    id: Arc<()>,
    owners: Vec<(Arc<dyn BlockEntity>, bool)>,
}

pub struct WorldBlockPlacer<'a> {
    world: &'a World,
    comparator_updates: Mutex<Option<TemplateUpdates<'a>>>,
    pub structure_entity_nbts: Vec<(NbtCompound, bool)>,
    pub changed_positions: Vec<(BlockPos, BlockStateId)>,
}

impl<'a> WorldBlockPlacer<'a> {
    #[must_use]
    pub const fn new(world: &'a World) -> Self {
        Self {
            world,
            comparator_updates: Mutex::new(None),
            structure_entity_nbts: Vec::new(),
            changed_positions: Vec::new(),
        }
    }

    pub(crate) fn place_without_data(&mut self, pos: &Vector3<i32>, state: &BlockState) {
        // Preserve Pumpkin's structure-block reset for untagged cells.
        if super::block_entity_type_name(state.id).is_some() {
            self.place(pos, state, super::BlockEntityWrite::Template(None));
        } else {
            self.set_block_state(pos, state);
        }
    }

    fn place(&mut self, pos: &Vector3<i32>, state: &BlockState, write: super::BlockEntityWrite) {
        let block_pos = BlockPos(*pos);
        let tagged = matches!(write, super::BlockEntityWrite::Template(Some(_)));
        let replace = matches!(write, super::BlockEntityWrite::Template(_));
        // The scheduler unpublishes chunks before the save hook. Keep the
        // final circuit readable from the first inventory write through finalize.
        let input = replace && state.id.has_analog_output_signal();
        let updates = self
            .comparator_updates
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let batch = if input {
            Some(updates.get_or_insert_with(|| TemplateUpdates {
                _unloads: self.world.level.hold_unloads(),
                id: Arc::new(()),
                owners: Vec::new(),
            }))
        } else if state.id.to_block() == &Block::COMPARATOR {
            // A reader placed later by this template belongs to the final circuit.
            updates.as_mut()
        } else {
            None
        };
        if let Some(batch) = &batch {
            self.world.deferred_chests().watch(&batch.id, block_pos);
        }
        let change = self.world.write_block_state(
            &block_pos,
            state.id,
            BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
            write,
            |_, _| true,
        );
        if let Some(batch) = batch {
            self.world.deferred_chests().finish_write(&batch.id);
            if input
                && let Some(change) = &change
                && (tagged || change.previous.to_block_id() == state.id.to_block_id())
                && let Some(entity) = &change.placed_entity
            {
                // Untagged resets of the same inventory also change its signal.
                batch.owners.push((entity.clone(), tagged));
            }
        }
        if let Some(change) = change {
            let replaced = replace || change.previous.to_block_id() != state.id.to_block_id();
            if replaced && change.previous.to_block().has_block_entity() {
                self.world.close_container_screens_at(&block_pos);
            }
            if replace && let Some(entity) = change.placed_entity {
                self.world.broadcast_block_entity(&entity);
            }
            self.changed_positions.push((block_pos, state.id));
        }
    }

    pub fn finalize(&self) {
        // StructureTemplate calls setChanged for tagged cells after placement.
        // A callback or a later cell may already have replaced this entity.
        let updates = self
            .comparator_updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(batch) = updates {
            self.world
                .refresh_template_comparators(batch.owners, &batch.id);
        }
        if let Some(world) = self.world.weak_self().and_then(|weak| weak.upgrade()) {
            for (nbt, finalize) in &self.structure_entity_nbts {
                world.spawn_structure_entity(nbt.clone(), None, *finalize);
            }
        }
    }
}

impl BlockPlacer for WorldBlockPlacer<'_> {
    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
        self.world
            .get_block_state_id(&BlockPos::new(pos.x, pos.y, pos.z))
    }

    fn set_block_state(&mut self, pos: &Vector3<i32>, state: &BlockState) {
        self.place(pos, state, super::BlockEntityWrite::IfChanged);
    }

    fn needs_default_block_entity_nbt(&self) -> bool {
        false
    }

    fn set_block_with_nbt(&mut self, pos: &Vector3<i32>, state: &BlockState, mut nbt: NbtCompound) {
        // StructureTemplate loads the tag into the entity created by the processed state.
        if nbt.get_int("x") == Some(pos.x)
            && nbt.get_int("y") == Some(pos.y)
            && nbt.get_int("z") == Some(pos.z)
            && let Some(name) = super::block_entity_type_name(state.id)
        {
            nbt.put_string("id", format!("minecraft:{name}"));
            self.place(pos, state, super::BlockEntityWrite::Template(Some(nbt)));
        } else {
            self.set_block_state(pos, state);
        }
    }

    fn add_template_entity(&mut self, nbt: NbtCompound, finalize: bool) {
        self.structure_entity_nbts.push((nbt, finalize));
    }

    fn get_height(&self, heightmap: HeightMap, x: i32, z: i32) -> Option<i32> {
        // Like `GravityProcessor` on a `ServerLevel`, the worldgen heightmaps read their live
        // counterparts. Loaded chunks keep no ocean floor heightmap.
        let heightmap = match heightmap {
            HeightMap::WorldSurfaceWg | HeightMap::WorldSurface => ChunkHeightmapType::WorldSurface,
            HeightMap::MotionBlocking => ChunkHeightmapType::MotionBlocking,
            HeightMap::MotionBlockingNoLeaves => ChunkHeightmapType::MotionBlockingNoLeaves,
            HeightMap::OceanFloorWg | HeightMap::OceanFloor => return None,
        };
        Some(self.world.get_heightmap_height(heightmap, x, z) + 1)
    }
}
