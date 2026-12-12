use super::flowing_trait::FlowingFluid;
use crate::{
    block::{FluidMetadata, fluid::FluidBehaviour},
    entity::EntityBase,
    world::World,
};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::{Block, BlockDirection, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::{tick::TickPriority, world::BlockFlags};
use std::sync::Arc;

pub struct FlowingWater;

impl FluidMetadata for FlowingWater {
    fn ids() -> Box<[u16]> {
        [Fluid::WATER.id].into()
    }
}

impl FlowingWater {
    fn receive_neighbor_fluids(world: &Arc<World>, block_pos: &BlockPos) -> bool {
        if world.get_block(block_pos) != &Block::WATER {
            return true;
        }
        for dir in BlockDirection::horizontal() {
            if world.get_block(&block_pos.offset(dir.to_offset())) != &Block::BLUE_ICE {
                continue;
            }
            if let Some(server) = world.server.upgrade() {
                let event = crate::plugin::api::events::block::block_form::BlockFormEvent::new(
                    world.clone(),
                    *block_pos,
                    &Block::BRITTLE_ICE,
                );
                let event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    return false;
                }
            }
            world.set_block_state(
                block_pos,
                Block::BRITTLE_ICE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            return false;
        }
        true
    }
}

impl FluidBehaviour for FlowingWater {
    fn placed(
        &self,
        world: &Arc<World>,
        fluid: &'static Fluid,
        state_id: BlockStateId,
        block_pos: &BlockPos,
        old_state_id: BlockStateId,
        _notify: bool,
    ) {
        if old_state_id != state_id && Self::receive_neighbor_fluids(world, block_pos) {
            world.schedule_fluid_tick(
                fluid,
                *block_pos,
                self.get_flow_speed(world),
                TickPriority::Normal,
            );
        }
    }

    fn on_scheduled_tick(&self, world: &Arc<World>, _fluid: &'static Fluid, block_pos: &BlockPos) {
        self.on_scheduled_tick_internal(world, self.fluid(), block_pos);
    }

    fn on_neighbor_update(
        &self,
        world: &Arc<World>,
        fluid: &'static Fluid,
        block_pos: &BlockPos,
        _notify: bool,
    ) {
        // Avoid rescheduling a fluid tick if one is already queued.
        if Self::receive_neighbor_fluids(world, block_pos)
            && !world.is_fluid_tick_scheduled(block_pos, fluid)
        {
            world.schedule_fluid_tick(
                fluid,
                *block_pos,
                self.get_flow_speed(world),
                TickPriority::Normal,
            );
        }
    }

    fn on_entity_collision(&self, entity: &dyn EntityBase) {
        entity.get_entity().extinguish();
    }
}

impl FlowingFluid for FlowingWater {
    fn fluid(&self) -> &'static Fluid {
        &Fluid::WATER
    }

    /// Determines if water can convert to source blocks based on game rules.
    fn can_convert_to_source(&self, world: &Arc<World>) -> bool {
        world.level_info.load().game_rules.water_source_conversion
    }
}
