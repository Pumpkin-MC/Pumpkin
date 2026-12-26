pub mod flowing_trait;
pub mod lava;
pub mod pathfinder;
pub mod physics;
pub mod water;

// Re-export for backward compatibility
pub mod flowing {
    pub use super::flowing_trait::*;
    pub use super::pathfinder::*;
    pub use super::physics::*;
}

use crate::entity::EntityBase;
use crate::world::World;
use pumpkin_data::BlockStateId;
use pumpkin_data::fluid::Fluid;
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

/// Fires `BlockFormEvent` and places the listener's block if the fluid is unchanged.
/// Returns `None` once placed, else whether the fluid is still there.
pub(crate) fn form_from_fluid(
    world: &Arc<World>,
    pos: &BlockPos,
    fluid_block: &'static pumpkin_data::Block,
    formed: &'static pumpkin_data::Block,
) -> Option<bool> {
    let state_id = world.get_block_state_id(pos);
    let event = crate::plugin::api::events::block::block_form::BlockFormEvent::new(
        world.clone(),
        *pos,
        formed,
    );
    if let Some(event) = world.fire_block_event(pos, fluid_block, event)
        && world
            .set_block_state_if(
                pos,
                event.block.default_state.id,
                pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                |id| id == state_id,
            )
            .is_some()
    {
        return None;
    }
    let current = world.get_block_state_id(pos);
    Some(current != state_id && pumpkin_data::Block::from_state_id(current) == fluid_block)
}

pub trait FluidBehaviour: Send + Sync {
    fn placed(
        &self,
        _world: &Arc<World>,
        _fluid: &'static Fluid,
        _state_id: BlockStateId,
        _block_pos: &BlockPos,
        _old_state_id: BlockStateId,
        _notify: bool,
    ) {
    }

    fn on_neighbor_update(
        &self,
        _world: &Arc<World>,
        _fluid: &'static Fluid,
        _block_pos: &BlockPos,
        _notify: bool,
    ) {
    }

    fn on_entity_collision(&self, _entity: &dyn EntityBase) {}

    fn on_scheduled_tick(
        &self,
        _world: &Arc<World>,
        _fluid: &'static Fluid,
        _block_pos: &BlockPos,
    ) {
    }

    fn random_tick(&self, _fluid: &'static Fluid, _world: &Arc<World>, _block_pos: &BlockPos) {}
}
