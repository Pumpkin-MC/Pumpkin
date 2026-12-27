//! Block updates: neighbor updates, shape updates and the queue they run through.
//!
//! Vanilla `NeighborUpdater`, `CollectingNeighborUpdater` and the update half of
//! `Level.setBlock`.
//!
//! TODO: replay periodic observer clocks and rings instead of running each step. Only
//! behaviour-identical if nothing outside the clock writes into its region, the replay takes
//! the same global tick orders, every block change still reaches clients and every output
//! update still leaves the region, and no plugin listens to block physics. Decide from the
//! `redstone_observer_clock_bench` gametest.

pub(super) mod updater;

use std::sync::Arc;

use pumpkin_data::fluid::Fluid;
use pumpkin_data::{Block, BlockDirection, BlockStateId, block_properties::is_air};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

use super::World;
use crate::block::OnNeighborUpdateArgs;
use crate::plugin::api::events::block::block_physics::BlockPhysicsEvent;

impl World {
    pub(super) fn update_block_neighbors(
        self: &Arc<Self>,
        position: &BlockPos,
        replaced_block_state_id: BlockStateId,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        rebuilt_input: Option<&Arc<dyn crate::block::entities::BlockEntity>>,
    ) {
        let old_block = Block::from_state_id(replaced_block_state_id);
        let new_block = Block::from_state_id(block_state_id);
        if flags.contains(BlockFlags::NOTIFY_NEIGHBORS) {
            self.update_neighbors_at(position, old_block, None);
            if block_state_id.has_analog_output_signal() {
                if let Some(entity) = rebuilt_input {
                    self.notify_input_comparators(position, Some(entity));
                } else {
                    self.update_neighbour_for_output_signal(position, new_block);
                }
            }
        } else if let Some(entity) = rebuilt_input {
            self.refresh_rebuilt_input(entity);
        }

        // Vanilla `Level.setBlock`: no shape updates past the update limit.
        // TODO: vanilla skips them only for UPDATE_KNOWN_SHAPE (16), not for
        // UPDATE_MOVE_BY_PISTON (64). Its pistons set the extended base and the finished
        // block with 67 and moving blocks with 324, all with shape updates, so observers see
        // them; here MOVED skips those. Fix together with the piston flags.
        if !flags.intersects(BlockFlags::MOVED | BlockFlags::UPDATE_KNOWN_SHAPE)
            && updater::shape_limit() > 0
        {
            let mut neighbour_update_flags = flags;
            neighbour_update_flags.remove(BlockFlags::NOTIFY_NEIGHBORS);
            neighbour_update_flags.remove(BlockFlags::SKIP_DROPS);
            self.block_registry.prepare(
                self,
                position,
                old_block,
                replaced_block_state_id,
                neighbour_update_flags,
            );
            self.block_registry
                .update_neighbors(self, position, neighbour_update_flags);
            self.block_registry.prepare(
                self,
                position,
                new_block,
                block_state_id,
                neighbour_update_flags,
            );
        }
    }

    /// Updates neighboring blocks of a block with a specified source block
    pub fn update_neighbors_at(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        source_block: &Block,
        except: Option<BlockDirection>,
    ) {
        updater::update_neighbors_at(self, block_pos, source_block, except);
    }

    /// Updates neighboring blocks of a block
    pub fn update_neighbors(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        except: Option<BlockDirection>,
    ) {
        let source_block = self.get_block(block_pos);
        self.update_neighbors_at(block_pos, source_block, except);
    }

    pub fn update_neighbor(self: &Arc<Self>, neighbor_block_pos: &BlockPos, source_block: &Block) {
        updater::update_neighbor(self, neighbor_block_pos, source_block);
    }

    fn execute_neighbor_update(
        self: &Arc<Self>,
        position: &BlockPos,
        source_position: &BlockPos,
        source_block: &Block,
        include_fluid: bool,
        comparator: Option<&updater::ComparatorReader>,
    ) {
        let (block, mut state_id) = self.get_block_and_state_id(position);
        let fluid = include_fluid.then(|| Fluid::of_block_state(state_id));

        // Build the event only for listeners; this runs for every neighbor update.
        if updater::physics_listeners()
            && let Some(server) = self.server.upgrade()
        {
            let ordinary_input = (block == &Block::COMPARATOR && comparator.is_none())
                .then(|| updater::AnalogInput::capture(self, *position, state_id));
            let event = server.plugin_manager.fire_blocking(
                &server,
                BlockPhysicsEvent::new(self.clone(), *position, *source_position),
            );
            if event.cancelled
                || comparator.is_some_and(|reader| !reader.update.is_current(position))
            {
                return;
            }
            // A listener can change the mode before the gate begins its calculation.
            if block == &Block::COMPARATOR {
                let Some(current) = self
                    .get_block_state_id_if_loaded(position)
                    .filter(|state| state.to_block() == block)
                else {
                    return;
                };
                if comparator
                    .map(|reader| &reader.input)
                    .or(ordinary_input.as_ref())
                    .is_some_and(|input| !input.is_current(self, *position, current))
                {
                    return;
                }
                state_id = current;
            }
        }

        if let Some(pumpkin_block) = self.block_registry.get_pumpkin_block(block.id) {
            let notify = || {
                pumpkin_block.on_neighbor_update(OnNeighborUpdateArgs {
                    world: self,
                    block,
                    position,
                    source_block,
                    notify: false,
                });
            };
            if block == &Block::COMPARATOR {
                self.with_comparator_reader(
                    *position,
                    state_id,
                    comparator.map(|reader| &reader.update),
                    notify,
                );
            } else {
                notify();
            }
        }

        if let Some(fluid) = fluid
            && let Some(pumpkin_fluid) = self.block_registry.get_pumpkin_fluid(fluid.id)
        {
            pumpkin_fluid.on_neighbor_update(self, fluid, position, false);
        }
    }

    pub fn update_neighbour_for_output_signal(
        self: &Arc<Self>,
        pos: &BlockPos,
        changed_block: &Block,
    ) {
        // A live block entity can be replaced during the first reader's event.
        // Block replacement also calls this with the outgoing block.
        if changed_block.has_block_entity()
            && let Some(state) = self.get_block_state_id_if_loaded(pos)
            && state.to_block() == changed_block
        {
            // Resolve saved data before the first reader captures its owner. Without
            // readers, leave the record dormant. Never create an empty replacement.
            let owner = std::cell::LazyCell::new(|| self.get_existing_block_entity(pos));
            updater::update_comparators(self, *pos, None, changed_block.id, || owner.as_ref());
        } else {
            self.for_each_comparator(pos, |target| self.update_neighbor(target, changed_block));
        }
    }

    pub fn update_from_neighbor_shapes(
        self: &Arc<Self>,
        state_id: BlockStateId,
        pos: &BlockPos,
    ) -> BlockStateId {
        let mut current_state_id = state_id;
        // Vanilla `Block.updateFromNeighbourShapes`: `UPDATE_SHAPE_ORDER`.
        for direction in BlockDirection::abstract_block_update_order() {
            let block = Block::from_state_id(current_state_id);
            let neighbor_pos = pos.offset(direction.to_offset());
            let neighbor_state_id = self.get_block_state_id(&neighbor_pos);
            current_state_id = self.block_registry.get_state_for_neighbor_update(
                self,
                block,
                current_state_id,
                pos,
                direction,
                &neighbor_pos,
                neighbor_state_id,
            );
        }
        current_state_id
    }

    pub fn replace_with_state_for_neighbor_update(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        direction: BlockDirection,
        flags: BlockFlags,
    ) {
        updater::update_shape(self, block_pos, direction, flags);
    }

    fn execute_shape_update(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        direction: BlockDirection,
        neighbor_pos: &BlockPos,
        neighbor_state_id: BlockStateId,
        flags: BlockFlags,
    ) {
        let (block, block_state_id) = self.get_block_and_state_id(block_pos);

        if flags.contains(BlockFlags::SKIP_REDSTONE_WIRE_STATE_REPLACEMENT)
            && *block == Block::REDSTONE_WIRE
        {
            return;
        }

        let new_state_id = self.block_registry.get_state_for_neighbor_update(
            self,
            block,
            block_state_id,
            block_pos,
            direction,
            neighbor_pos,
            neighbor_state_id,
        );

        if new_state_id != block_state_id {
            if is_air(new_state_id) {
                let mut break_flags = flags | BlockFlags::NOTIFY_ALL;
                let Some(drop_items) = self.shape_destroy_drops(
                    block_pos,
                    block,
                    !break_flags.contains(BlockFlags::SKIP_DROPS),
                ) else {
                    return;
                };
                break_flags.set(BlockFlags::SKIP_DROPS, !drop_items);
                self.break_block_if_state(block_pos, block_state_id, break_flags, None);
            } else {
                // Vanilla `Block.updateOrDestroy`: nested sets may drop items again.
                self.set_block_state(block_pos, new_state_id, flags - BlockFlags::SKIP_DROPS);
            }
        }
    }

    /// A cancelled removal has no drop decision.
    pub(super) fn shape_destroy_drops(
        self: &Arc<Self>,
        pos: &BlockPos,
        block: &'static Block,
        should_drop: bool,
    ) -> Option<bool> {
        let Some(server) = self.server.upgrade() else {
            return Some(should_drop);
        };
        let event = server.plugin_manager.fire_blocking(
            &server,
            crate::plugin::api::events::block::block_destroy::BlockDestroyEvent::new(
                self.clone(),
                block,
                *pos,
                should_drop,
            ),
        );
        (!event.cancelled).then_some(event.should_drop)
    }
}
