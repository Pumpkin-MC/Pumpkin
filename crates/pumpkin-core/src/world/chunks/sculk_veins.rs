//! Finishes generated blocks once the chunk is loaded, mostly sculk veins, to be widened.

use crate::block::OnScheduledTickArgs;
use crate::world::World;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::{Block, BlockDirection, BlockStateId};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::{ChunkData, io::Dirtiable};
use pumpkin_world::chunk_system::ChunkPos;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;
use rustc_hash::FxHashSet;
use std::sync::Arc;

impl World {
    // Loading a neighbor can let water flow from a vein outside simulation distance.
    pub(in crate::world) fn pending_generation_chunks(
        &self,
        loaded: impl IntoIterator<Item = ChunkPos>,
    ) -> Vec<Arc<ChunkData>> {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        let mut owners = FxHashSet::default();
        // Drain before processing, so a competing writer costs at most one retry per tick.
        while let Some(owner) = self.generation_retries.pop() {
            owners.insert(owner);
        }
        for pos in loaded {
            for x in pos.x - 1..=pos.x + 1 {
                for z in pos.y - 1..=pos.y + 1 {
                    owners.insert(ChunkPos::new(x, z));
                }
            }
        }
        // Release the chunk map guard before checking the pending work.
        owners
            .into_iter()
            .filter_map(|owner| self.level.read_chunk_sync(&owner, Arc::clone))
            .filter(|chunk| {
                let data = chunk
                    .custom_data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                data.child_tags.contains_key(VeinRules::PENDING_VEINS)
                    || data.child_tags.contains_key(
                        pumpkin_world::generation::proto_chunk::ProtoChunk::POST_PROCESSING,
                    )
            })
            .collect()
    }

    pub(in crate::world) fn finish_generated_blocks(self: &Arc<Self>, chunks: Vec<Arc<ChunkData>>) {
        if chunks.is_empty() {
            return;
        }
        let Some(water) = self.block_registry.get_pumpkin_fluid(Fluid::WATER.id) else {
            return;
        };
        for chunk in chunks {
            self.post_process_generation(&chunk);
            self.finish_chunk_veins(&chunk, |pos| {
                water.on_scheduled_tick(self, &Fluid::WATER, &pos);
            });
        }
    }

    pub(in crate::world) fn finish_chunk_veins(
        self: &Arc<Self>,
        chunk: &Arc<ChunkData>,
        tick_water: impl Fn(BlockPos),
    ) {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        // The tick and /forceload can both consume load notices, so only
        // copy the queue once this chunk is reserved.
        let data = || {
            chunk
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let Some(_owner) = self.level.reserve_vein_owner(chunk) else {
            // Another flow may be using this owner as its outlet.
            self.generation_retries
                .push(ChunkPos::new(chunk.x, chunk.z));
            return;
        };
        let (mut pending, mut ticked) = {
            let data = data();
            let Some(pending) = data.get_long_array(VeinRules::PENDING_VEINS) else {
                return;
            };
            (
                pending.to_vec(),
                data.get_long_array(Self::TICKED_VEINS)
                    .unwrap_or_default()
                    .as_chunks::<2>()
                    .0
                    .to_vec(),
            )
        };
        let previous_ticks = ticked.len();
        let mut completed = 0;
        for &packed in &pending {
            let pos = BlockPos::from_i64(packed);
            if pos.chunk_position() == ChunkPos::new(chunk.x, chunk.z)
                && self.is_in_build_limit(pos)
                && !self.finish_wet_vein(chunk, pos, &mut ticked, &tick_water)
            {
                // Later fluid ticks can change the faces this entry still needs to check.
                break;
            }
            ticked.retain(|&[mark, _]| mark != packed);
            completed += 1;
        }
        if completed != 0 || previous_ticks != ticked.len() {
            pending.drain(..completed);
            let mut data = data();
            for (key, positions) in [
                (VeinRules::PENDING_VEINS, pending),
                (Self::TICKED_VEINS, ticked.into_flattened()),
            ] {
                if positions.is_empty() {
                    data.child_tags.remove(key);
                } else {
                    data.put(key, NbtTag::LongArray(positions));
                }
            }
            chunk.mark_dirty(true);
        }
    }

    // Pairs of position and original face mask when a nested break left water.
    // Zero means no residual water to remove. Never persist registry ordinals.
    const TICKED_VEINS: &str = "pumpkin:sculk_vein_fluid_ticked";

    fn tick_vein_water(
        self: &Arc<Self>,
        pos: BlockPos,
        initial: BlockStateId,
        region: &[(ChunkPos, Arc<ChunkData>)],
        ticked: &mut Vec<[i64; 2]>,
        tick_water: &impl Fn(BlockPos),
    ) -> Option<i64> {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;
        if let Some(&[_, faces]) = ticked.iter().find(|mark| mark[0] == pos.as_long()) {
            return Some(faces);
        }
        // An outlet can be in a different chunk. Keep the loaded fluid search
        // area published until the callback has written its chosen outlets.
        let mut neighbors = Vec::new();
        for (key, chunk) in region {
            if *key != pos.chunk_position() {
                neighbors.push(self.level.reserve_vein_owner(chunk)?);
            }
        }
        tick_water(pos);
        let current = self.get_block_state_id_if_loaded(&pos);
        if current == Some(initial) {
            // Java ticks liquid blocks after their fluid. For sculk growth,
            // the neighbor shape pass schedules water without changing the block.
            if initial == Block::WATER.default_state.id {
                if let Some(handler) = self.block_registry.get_pumpkin_block(Block::WATER.id) {
                    handler.on_scheduled_tick(OnScheduledTickArgs {
                        world: self,
                        block: &Block::WATER,
                        state_id: initial,
                        position: &pos,
                    });
                }
            } else if initial.to_block_id() != Block::SCULK_VEIN.id {
                self.update_from_neighbor_shapes(initial, &pos);
            }
        }
        drop(neighbors);
        let faces = if initial.to_block_id() == Block::SCULK_VEIN.id
            && current == Some(Block::WATER.default_state.id)
        {
            BlockDirection::all()
                .into_iter()
                .filter(|&face| VeinRules::has_face(initial, face))
                .fold(0i64, |mask, face| mask | (1 << face.to_index()))
        } else {
            0
        };
        ticked.push([pos.as_long(), faces]);
        Some(faces)
    }

    fn loaded_vein_region(
        &self,
        owner: &Arc<ChunkData>,
        pos: BlockPos,
    ) -> Option<Vec<(ChunkPos, Arc<ChunkData>)>> {
        // The fluid search reaches slope_find_distance + 1. Include the
        // neighbors of its outlets for nested shape updates.
        let reach = i32::from(
            Fluid::WATER
                .flow_in(self.dimension.fast_lava)
                .slope_find_distance,
        ) + 2;
        let mut region = Vec::with_capacity(4);
        for x in (pos.0.x - reach) >> 4..=(pos.0.x + reach) >> 4 {
            for z in (pos.0.z - reach) >> 4..=(pos.0.z + reach) >> 4 {
                let key = ChunkPos::new(x, z);
                let chunk = self.level.read_chunk_sync(&key, Arc::clone)?;
                if key == pos.chunk_position() && !Arc::ptr_eq(&chunk, owner) {
                    return None;
                }
                region.push((key, chunk));
            }
        }
        Some(region)
    }

    fn finish_wet_vein(
        self: &Arc<Self>,
        owner: &Arc<ChunkData>,
        pos: BlockPos,
        ticked: &mut Vec<[i64; 2]>,
        tick_water: &impl Fn(BlockPos),
    ) -> bool {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        let Some(initial) = self.get_block_state_id_if_loaded(&pos) else {
            return false;
        };
        let source = Block::WATER.default_state.id;
        let wet = |state: BlockStateId| {
            state.to_block_id() == Block::SCULK_VEIN.id && state.is_waterlogged()
        };
        if !VeinRules::needs_water_tick(initial) {
            return true;
        }
        let Some(region) = self.loaded_vein_region(owner, pos) else {
            return false;
        };
        let still_loaded = || {
            region.iter().all(|(key, chunk)| {
                self.level
                    .read_chunk_sync(key, |current| Arc::ptr_eq(chunk, current))
                    == Some(true)
            })
        };
        let Some(residual) = self.tick_vein_water(pos, initial, &region, ticked, tick_water) else {
            self.generation_retries.push(pos.chunk_position());
            return false;
        };
        if !still_loaded() {
            return false;
        }
        let Some(current) = self.get_block_state_id_if_loaded(&pos) else {
            return false;
        };
        // Nested flow can already have removed a subset of the original
        // faces. Never restore one, or replace a new block placed by a callback.
        let supported = |face: BlockDirection| {
            let support = pos.offset(face.to_offset());
            self.get_block_state_id_if_loaded(&support)
                .is_some_and(|id| VeinRules::supports_face(id.to_state(), face))
        };
        let updated = if current == source && residual != 0 {
            if BlockDirection::all()
                .into_iter()
                .any(|face| residual & (1 << face.to_index()) != 0 && supported(face))
            {
                return still_loaded();
            }
            BlockStateId::AIR
        } else if wet(current)
            && wet(initial)
            && BlockDirection::all().into_iter().all(|face| {
                !VeinRules::has_face(current, face) || VeinRules::has_face(initial, face)
            })
        {
            VeinRules::supported_state(current, supported)
        } else {
            return true;
        };
        if !still_loaded() {
            return false;
        }
        // This chunk may already be visible outside simulation distance.
        if updated != current
            && self
                .set_block_state_if(
                    &pos,
                    updated,
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
                    |observed| observed == current,
                )
                .is_none()
        {
            self.generation_retries.push(pos.chunk_position());
            return false;
        }
        if !still_loaded() {
            return false;
        }
        if updated != BlockStateId::AIR && self.get_block_state_id_if_loaded(&pos) == Some(updated)
        {
            let flow = Fluid::WATER.flow_in(self.dimension.fast_lava);
            self.schedule_fluid_tick(&Fluid::WATER, pos, flow.tick_delay, TickPriority::Normal);
        }
        true
    }
}
