//! Block light. Vanilla `BlockLightEngine`.

use super::{DynamicLightEngine, Increase};
use crate::lighting::chunk_access::ChunkCursor;
use crate::lighting::decayed;
use crate::lighting::occlusion;
use crate::lighting::provider::BlockLightProvider;
use pumpkin_data::BlockDirection;
use pumpkin_util::math::position::BlockPos;

impl DynamicLightEngine {
    pub fn queue_block_light_decrease(&self, pos: BlockPos, level: u8) {
        self.block_decrease.push((pos, level));
    }

    /// Spreads the light already stored at `pos`.
    pub fn queue_block_light_increase(&self, pos: BlockPos, level: u8) {
        self.block_increase.push((
            pos,
            Increase {
                level,
                from_emission: false,
            },
        ));
    }

    /// Vanilla `QueueEntry.increaseLightFromEmission`: `pos` emits `level`, which is not
    /// stored yet.
    pub(super) fn queue_block_light_emission(&self, pos: BlockPos, level: u8) {
        self.block_increase.push((
            pos,
            Increase {
                level,
                from_emission: true,
            },
        ));
    }

    pub(super) fn propagate_block_light_increase(
        &self,
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        entry: Increase,
    ) {
        let Some((light_level, from_id)) = Self::increase_source(cursor, pos, entry, true) else {
            return;
        };
        Self::for_each_neighbor(cursor, pos, |chunk, cell, neighbor_pos, dir| {
            if let Some(new_light) = ChunkCursor::raise_light::<BlockLightProvider>(
                chunk,
                cell,
                from_id,
                dir,
                light_level,
            ) && new_light > 1
            {
                self.queue_block_light_increase(neighbor_pos, new_light);
            }
        });
    }

    pub(super) fn propagate_block_light_decrease(
        &self,
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        removed_light_level: u8,
    ) {
        // `None` is unloaded or out of range, not dark. A fabricated 0 passes the guard below,
        // darkening the loaded cross-border neighbours from a source that was never read.
        let Some(current_level) = cursor.block_light(pos) else {
            return;
        };

        // Only propagate decrease if this position hasn't already been reset to 0
        // This prevents positions that were intentionally set to 0 from propagating light
        if current_level == 0 && removed_light_level > 0 {
            // This position was already darkened, so propagate the darkness to neighbors
            Self::for_each_neighbor(cursor, pos, |chunk, cell, neighbor_pos, dir| {
                ChunkCursor::lower_light::<BlockLightProvider, _>(
                    chunk,
                    cell,
                    |neighbor_light, state_id| {
                        if occlusion::face_occludes(state_id, dir.opposite()) {
                            return (None, ());
                        }
                        let neighbor_state = state_id.to_state();
                        if neighbor_light > decayed(removed_light_level, neighbor_state.opacity) {
                            // Brighter light from another source, re-propagate from it
                            self.queue_block_light_increase(neighbor_pos, neighbor_light);
                            return (None, ());
                        }
                        // Vanilla: zero it even when it emits, or the removed light it
                        // passed on would stay behind. Its own emission comes back after.
                        let neighbor_luminance = neighbor_state.luminance;
                        if neighbor_luminance < neighbor_light {
                            self.queue_block_light_decrease(neighbor_pos, neighbor_light);
                        }
                        if neighbor_luminance > 0 {
                            self.queue_block_light_emission(neighbor_pos, neighbor_luminance);
                        }
                        (Some(0), ())
                    },
                );
            });
        }
    }

    /// Vanilla `BlockLightEngine.checkNode`.
    pub(super) fn check_block_node(
        &self,
        cursor: &mut ChunkCursor,
        pos: BlockPos,
        state: &'static pumpkin_data::BlockState,
    ) {
        // An unloaded chunk keeps the previous behaviour on purpose: it reads as void air,
        // so nothing is written and the neighbour pass below still runs.
        let current_light = cursor
            .resolve(&pos)
            .and_then(|(chunk, cell)| ChunkCursor::block_light_at(chunk, cell))
            .unwrap_or(0);
        let expected_light = state.luminance;

        // Vanilla `BlockLightEngine.checkNode`. Zero, not the emission: light from elsewhere
        // can still reach this cell, and the decrease pulls it back in from the neighbours.
        if expected_light < current_light {
            cursor.set_block_light(&pos, 0);
            self.queue_block_light_decrease(pos, current_light);
        } else {
            self.pull_block_light_in(cursor, pos, expected_light);
        }
        if expected_light > 0 {
            self.queue_block_light_emission(pos, expected_light);
        }
    }

    /// Vanilla `PULL_LIGHT_IN_ENTRY`: brighter neighbours spread into the cell again.
    fn pull_block_light_in(&self, cursor: &mut ChunkCursor, pos: BlockPos, current_light: u8) {
        for dir in BlockDirection::all() {
            let neighbor_pos = pos.offset(dir.to_offset());
            if let Some(neighbor_light) = cursor.block_light(&neighbor_pos)
                && neighbor_light > current_light + 1
            {
                self.queue_block_light_increase(neighbor_pos, neighbor_light);
            }
        }
    }
}
