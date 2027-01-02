//! Block writes on `World` and everything that follows a write.
//!
//! Vanilla `Level.setBlock`.

use crate::block::entities::beacon::BeaconBlockEntity;
use crate::block::entities::command_block::CommandBlockEntity;
use crate::block::entities::decorated_pot::DecoratedPotBlockEntity;
use crate::block::entities::potent_sulfur::PotentSulfurBlockEntity;
use crate::block::entities::{BlockEntity, block_entity_from_nbt};
use crate::world::World;
use crate::world::redstone::moving_blocks::MovingBlocks;
use pumpkin_data::poi_type::PoiType;
use pumpkin_data::{Block, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::io::Dirtiable;
use pumpkin_world::world::BlockFlags;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(in crate::world) struct BlockChange {
    pub(in crate::world) previous: BlockStateId,
    pub(in crate::world) outgoing_entity: Option<Arc<dyn BlockEntity>>,
}

fn detach_before_callbacks(old: &Block, new: &Block) -> bool {
    old == &Block::CREAKING_HEART
        || old == &Block::SCULK_SHRIEKER
        || old == &Block::DECORATED_POT
        // A moving block must not be saved without its entity.
        || old == &Block::MOVING_PISTON
        || (old.has_block_entity() && old.block_entity_type == new.block_entity_type)
}

impl World {
    pub fn set_block_state(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> BlockStateId {
        if !self.is_in_build_limit(*position) {
            return Block::AIR.default_state.id;
        }
        let replaced_block_state_id = self
            .write_block_state_if(position, block_state_id, |_| true)
            .unwrap_or(BlockChange {
                previous: Block::AIR.default_state.id,
                outgoing_entity: None,
            });
        self.on_block_state_set(position, replaced_block_state_id, block_state_id, flags)
    }

    /// Defers block entity removal and shape updates until every summon cell is cleared.
    pub(crate) fn clear_summon_blocks(
        self: &Arc<Self>,
        cells: &[(BlockPos, BlockStateId)],
    ) -> bool {
        // Competing summons must claim the same solid cell first, regardless of orientation.
        let mut ordered = cells.to_vec();
        ordered.sort_unstable_by_key(|(pos, _)| (pos.0.x, pos.0.y, pos.0.z));
        let air = BlockStateId::AIR;
        let mut changes: Vec<(BlockPos, BlockChange)> = Vec::with_capacity(ordered.len());
        for (pos, expected) in ordered {
            let Some(change) = self.write_block_state_if(&pos, air, |state| state == expected)
            else {
                // No callbacks have run. Leave any intervening placement alone.
                for (pos, change) in changes {
                    self.write_block_state_if(&pos, change.previous, |state| state == air);
                }
                return false;
            };
            changes.push((pos, change));
        }
        // A shape update can run plugins that place a new block entity in a cleared cell.
        let flags = BlockFlags::NOTIFY_LISTENERS;
        for (pos, change) in changes {
            self.on_block_state_set(&pos, change, air, flags | BlockFlags::UPDATE_KNOWN_SHAPE);
        }
        for &(pos, previous) in cells {
            if previous != air && self.get_block_state_id_if_loaded(&pos) == Some(air) {
                self.update_block_neighbors(&pos, previous, air, flags);
            }
        }
        true
    }

    /// `set_block_state`, but only when `condition` accepts the current state. The check and
    /// the write are atomic, so a block another task placed in between is never overwritten.
    /// Returns the replaced state, or `None` when nothing was written.
    pub fn set_block_state_if(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        condition: impl FnOnce(BlockStateId) -> bool,
    ) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        let replaced_block_state_id =
            self.write_block_state_if(position, block_state_id, condition)?;
        Some(self.on_block_state_set(position, replaced_block_state_id, block_state_id, flags))
    }

    /// Replaces the moving block at `position` with the state from `final_state` and removes its
    /// block entity in the same chunk access. If the chunk unloads first, both stay saved and
    /// the move finishes after the reload. Returns whether the block was replaced.
    pub(crate) fn finish_moving_block(
        self: &Arc<Self>,
        position: &BlockPos,
        flags: BlockFlags,
        final_state: impl FnOnce() -> BlockStateId,
    ) -> bool {
        let is_moving = |id: BlockStateId| id.to_block() == &Block::MOVING_PISTON;
        let Some(current) = self.get_block_state_id_if_loaded(position) else {
            return false;
        };
        let state = is_moving(current).then(final_state);
        // Only a broken save moves a moving block. Without a block change the write below
        // would keep its entity.
        if state.is_none_or(is_moving) {
            self.remove_block_entity(position);
        }
        let Some(state) = state else {
            return false;
        };
        self.set_block_state_if(position, state, flags, is_moving)
            .is_some()
    }

    /// Writes the state into the loaded chunk
    pub(in crate::world) fn write_block_state_if(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        condition: impl FnOnce(BlockStateId) -> bool,
    ) -> Option<BlockChange> {
        self.write_block_state_checked(position, block_state_id, condition, |_| true)
    }

    pub(in crate::world) fn write_block_state_checked(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        condition: impl FnOnce(BlockStateId) -> bool,
        matches_heart: impl Fn(Option<&Arc<dyn BlockEntity>>) -> bool,
    ) -> Option<BlockChange> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.level
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                let mut outgoing_entity = None;
                let replaced_block_state_id = chunk.set_block_absolute_y_if(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                    block_state_id,
                    |old| {
                        if !condition(old) {
                            return false;
                        }
                        let old_block = old.to_block();
                        let new_block = block_state_id.to_block();
                        // A later placement can install another entity of the same type
                        // before the callbacks run. Claim the outgoing one with the write.
                        if old_block != new_block
                            && detach_before_callbacks(old_block, new_block)
                            && !self
                                .block_registry
                                .get_pumpkin_block(new_block.id)
                                .is_some_and(|block| {
                                    block.should_changed_state_keep_block_entity(old_block)
                                })
                        {
                            let mut pending = chunk
                                .pending_block_entities
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let mut live = self.block_entities.get_mut(&chunk_coordinate);
                            if !matches_heart(
                                live.as_ref().and_then(|entities| entities.get(position)),
                            ) {
                                return false;
                            }
                            let saved = pending.remove(position);
                            let removed =
                                live.as_mut().and_then(|entities| entities.remove(position));
                            if let Some(ref entity) = removed
                                && entity.is_ticking()
                            {
                                self.untrack_ticking_block_entity(chunk_coordinate, position);
                            }
                            drop(live);
                            if removed.is_some() {
                                self.remove_empty_block_entity_chunk(chunk_coordinate);
                            }
                            outgoing_entity =
                                removed.or_else(|| saved.as_ref().and_then(block_entity_from_nbt));
                            self.custom_block_entity_data.remove(position);
                        }
                        true
                    },
                )?;
                // Mark chunk dirty if it isn't already
                if replaced_block_state_id != block_state_id && !chunk.is_dirty() {
                    chunk.mark_dirty(true);
                }
                Some(BlockChange {
                    previous: replaced_block_state_id,
                    outgoing_entity,
                })
            })
            .flatten()
    }

    /// Everything `set_block_state` does after the chunk write: callbacks, neighbour updates,
    /// client sync, POI and lighting.
    fn update_poi(
        &self,
        position: &BlockPos,
        old_state_id: BlockStateId,
        new_state_id: BlockStateId,
    ) {
        let old = PoiType::from_state_id(old_state_id.as_u16());
        let new = PoiType::from_state_id(new_state_id.as_u16());
        if old == new {
            return;
        }
        let mut poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if old.is_some() {
            poi.remove(position);
        }
        if let Some(poi_type) = new {
            poi.add_poi(*position, poi_type);
            self.mark_poi_active();
        }
    }

    pub(in crate::world) fn on_block_state_set(
        self: &Arc<Self>,
        position: &BlockPos,
        change: BlockChange,
        mut block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> BlockStateId {
        let replaced_block_state_id = change.previous;
        if change
            .outgoing_entity
            .as_deref()
            .is_some_and(MovingBlocks::is_moving_block)
        {
            self.moving_blocks.untrack(position);
        }
        if !flags.contains(BlockFlags::FORCE_STATE) && replaced_block_state_id == block_state_id {
            return block_state_id;
        }

        let old_block = Block::from_state_id(replaced_block_state_id);
        let new_block = Block::from_state_id(block_state_id);
        let is_new_block = old_block != new_block;
        let block_moved = flags.contains(BlockFlags::MOVED);

        if let Some(entity) = change.outgoing_entity {
            if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
                entity.pre_remove_side_effects(self, replaced_block_state_id);
                entity.clone().on_block_replaced(self, position);
            }
            entity.set_removed(self);
            let Some(current) = self.get_block_state_id_if_loaded(position) else {
                return replaced_block_state_id;
            };
            if current.to_block() != new_block
                || (new_block.has_block_entity() && self.get_block_entity(position).is_some())
            {
                // The nested write only saw the intermediate state, not the departing block entity.
                if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                    self.send_block_updated(position, replaced_block_state_id, current);
                }
                self.update_block_neighbors(position, replaced_block_state_id, current, flags);
                self.update_block_lighting(position, replaced_block_state_id, current);
                if flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved {
                    self.update_neighbour_for_output_signal(position, old_block);
                }
                return replaced_block_state_id;
            }
            // A same-block update skips placement, so finish it with the latest state.
            block_state_id = current;
        }
        if is_new_block
            && old_block.has_block_entity()
            && !detach_before_callbacks(old_block, new_block)
            && let Some(entity) = self.get_block_entity(position)
        {
            if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
                entity.pre_remove_side_effects(self, replaced_block_state_id);
                entity.on_block_replaced(self, position);
            }
            self.remove_block_entity(position);
        }

        if is_new_block && (flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved) {
            self.block_registry.on_state_replaced(
                self,
                old_block,
                position,
                replaced_block_state_id,
                block_moved,
                flags,
            );
        }

        if !flags.contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK)
            && replaced_block_state_id != block_state_id
        {
            self.on_block_placed(
                position,
                new_block,
                block_state_id,
                replaced_block_state_id,
                block_moved,
            );
        } else if is_new_block
            && new_block.has_block_entity()
            && self.get_block_entity(position).is_none()
            && let Some(entity) =
                crate::block::entities::create_block_entity_for_state(block_state_id, *position)
        {
            self.add_block_entity(entity);
        }

        if !is_new_block && new_block == &Block::CREAKING_HEART {
            self.level
                .read_chunk_sync(&position.chunk_position(), |chunk| {
                    self.refresh_heart_ticker(chunk, *position);
                });
        }

        // Level.java setBlock
        if self.get_block_state_id(position) == block_state_id {
            if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                self.send_block_updated(position, replaced_block_state_id, block_state_id);
            }

            self.update_block_neighbors(position, replaced_block_state_id, block_state_id, flags);
            self.update_poi(position, replaced_block_state_id, block_state_id);
        }

        self.update_block_lighting(position, replaced_block_state_id, block_state_id);
        replaced_block_state_id
    }

    fn update_block_lighting(
        &self,
        position: &BlockPos,
        previous: BlockStateId,
        current: BlockStateId,
    ) {
        // Redstone re-routing, fences connecting, leaves updating their distance: most
        // block changes leave every light property alone and never reach the engine.
        let old_state = previous.to_state();
        let new_state = current.to_state();
        if pumpkin_world::lighting::LightEngine::has_different_light_properties(
            old_state, new_state,
        ) {
            self.level.light_engine.update_lighting_at(*position);
        }
    }

    /// Runs the placed callbacks for a block and its fluid, like vanilla `BlockState.onPlace`.
    pub(crate) fn on_block_placed(
        self: &Arc<Self>,
        position: &BlockPos,
        new_block: &Block,
        block_state_id: BlockStateId,
        replaced_block_state_id: BlockStateId,
        moved: bool,
    ) {
        self.block_registry.on_placed(
            self,
            new_block,
            block_state_id,
            position,
            replaced_block_state_id,
            moved,
        );
        if new_block == replaced_block_state_id.to_block() {
            return;
        }
        let new_fluid = self.get_fluid(position);
        self.block_registry.on_placed_fluid(
            self,
            new_fluid,
            block_state_id,
            position,
            replaced_block_state_id,
            moved,
        );
    }

    /// Mirrors `ServerLevel.updateNeighboursOnBlockSet(pos, oldState)`.
    pub fn update_neighbours_on_block_set(
        self: &Arc<Self>,
        pos: &BlockPos,
        old_state_id: BlockStateId,
    ) {
        let current_state_id = self.get_block_state_id(pos);
        let current_block = Block::from_state_id(current_state_id);
        let old_block = Block::from_state_id(old_state_id);
        if old_block != current_block {
            self.block_registry.on_state_replaced(
                self,
                old_block,
                pos,
                old_state_id,
                false,
                BlockFlags::NOTIFY_NEIGHBORS,
            );
        }
        self.update_neighbors_at(pos, current_block, None);
        if current_state_id.has_analog_output_signal() {
            self.update_neighbour_for_output_signal(pos, current_block);
        }
    }

    /// Loads custom NBT into the block entity at `pos` while preserving its `id` and coordinates.
    /// Returns `None` if no block entity exists at `pos`, or `Some(changed)` indicating whether
    /// the serialized block-entity fields changed.
    pub fn load_block_entity_nbt(
        self: &Arc<Self>,
        pos: BlockPos,
        tag: &NbtCompound,
    ) -> Option<bool> {
        let existing = self.get_block_entity(&pos)?;
        let mut before = NbtCompound::new();
        existing.write_nbt(&mut before);

        let mut load_nbt = tag.clone();
        load_nbt.put_string("id", existing.resource_location().to_string());
        load_nbt.put_int("x", pos.0.x);
        load_nbt.put_int("y", pos.0.y);
        load_nbt.put_int("z", pos.0.z);
        // A beacon menu holds the live data delegate across /data edits.
        let reloaded = if let Some(beacon) = existing.as_any().downcast_ref::<BeaconBlockEntity>() {
            beacon.load_additional(&load_nbt);
            existing.clone()
        } else if let Some(sulfur) = existing.as_any().downcast_ref::<PotentSulfurBlockEntity>() {
            sulfur.load_additional(&load_nbt);
            existing.clone()
        } else if let Some(command) = existing.as_any().downcast_ref::<CommandBlockEntity>() {
            // A running command can edit its own block and still has to report its result.
            let was_auto = command.auto.load(Ordering::Relaxed);
            command.load_additional(&load_nbt);
            crate::block::blocks::command::CommandBlock::schedule_auto_if_needed(
                self, command, &pos, was_auto,
            );
            existing.clone()
        } else {
            if let Some(pot) = existing.as_any().downcast_ref::<DecoratedPotBlockEntity>() {
                pot.exclude_active_roll(&mut load_nbt);
            }
            block_entity_from_nbt(&load_nbt)?
        };

        let mut after = NbtCompound::new();
        reloaded.write_nbt(&mut after);
        let changed = before != after;

        reloaded.set_world(Arc::downgrade(self));
        self.add_block_entity(reloaded.clone());
        let mut full_nbt = NbtCompound::new();
        reloaded.write_internal(&mut full_nbt);
        self.add_block_entity_nbt(pos, &full_nbt);

        reloaded.on_nbt_loaded(self, Some(existing.as_ref()));
        if changed {
            reloaded.set_changed(self);
        }
        let current_state_id = self.get_block_state_id(&pos);
        self.send_block_updated(&pos, current_state_id, current_state_id);
        if current_state_id.has_analog_output_signal() {
            self.update_neighbour_for_output_signal(&pos, Block::from_state_id(current_state_id));
        }

        Some(changed)
    }

    /// Mirrors `BlockInput.place(level, pos, update)`.
    pub fn place_block_input(
        self: &Arc<Self>,
        pos: &BlockPos,
        input: &crate::command::argument_types::block::BlockInput,
        flags: BlockFlags,
    ) -> bool {
        let mut state_id = if flags.contains(BlockFlags::UPDATE_KNOWN_SHAPE) {
            input.state_id
        } else {
            let shaped = self.update_from_neighbor_shapes(input.state_id, pos);
            if pumpkin_data::block_properties::is_air(shaped) {
                input.state_id
            } else {
                shaped
            }
        };
        state_id = input.overwrite_defined_properties(state_id);

        let replaced_state_id = self.set_block_state(pos, state_id, flags);
        let nbt_affected = input
            .nbt
            .as_ref()
            .is_some_and(|tag| self.load_block_entity_nbt(*pos, tag) == Some(true));

        replaced_state_id != state_id || nbt_affected
    }
}
