//! Moving blocks at chunk borders and across chunk saves.

use pumpkin_data::{BlockDirection, BlockState};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::io::Dirtiable;

use crate::block::entities::BlockEntity;
use crate::world::World;

/// The position checks of vanilla `PistonBaseBlock.isPushable`.
///
/// Inside the height limit and the world border, and not pushed off the top or bottom of the
/// world. Vanilla loads a chunk when the resolver reads it; Pumpkin can't, so an unloaded cell
/// stops the push instead of reading as air and losing the blocks moved into it.
#[must_use]
pub fn is_pushable_at(
    world: &World,
    pos: &BlockPos,
    state: &BlockState,
    direction: BlockDirection,
) -> bool {
    let within_border = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_within_bounds(f64::from(pos.0.x), f64::from(pos.0.z), 0.0);
    if !within_border || !world.is_loaded(pos) {
        return false;
    }
    if state.is_air() {
        return true;
    }
    !(direction == BlockDirection::Down && pos.0.y == world.get_bottom_y()
        || direction == BlockDirection::Up && pos.0.y == world.get_top_y())
}

/// Writes a moving block's current state into its chunk's saved block entities. The chunk
/// system saves that copy when it unloads the chunk, and a moving block changes every tick.
pub fn refresh_saved(world: &World, block_entity: &dyn BlockEntity) {
    let pos = block_entity.get_position();
    let mut nbt = NbtCompound::new();
    block_entity.write_internal(&mut nbt);
    world.level.read_chunk_sync(&pos.chunk_position(), |chunk| {
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pos, nbt.clone());
        chunk.mark_dirty(true);
    });
}
