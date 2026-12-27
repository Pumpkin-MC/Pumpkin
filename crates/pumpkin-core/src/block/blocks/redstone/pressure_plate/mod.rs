use std::sync::Arc;

use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId};
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos};
use pumpkin_world::{
    tick::TickPriority,
    world::{BlockAccessor, BlockFlags},
};

use crate::{
    block::{OnEntityCollisionArgs, OnStateReplacedArgs},
    world::World,
};

pub mod plate;
pub mod weighted;

#[cfg(test)]
mod tests;

// Vanilla pressure plates detect entities in a centered 14x4x14-pixel volume.
const PRESSURE_PLATE_DETECTION_BOX: BoundingBox = BoundingBox::new_array(
    [1.0 / 16.0, 0.0, 1.0 / 16.0],
    [15.0 / 16.0, 4.0 / 16.0, 15.0 / 16.0],
);

fn detection_box_at(pos: &BlockPos) -> BoundingBox {
    PRESSURE_PLATE_DETECTION_BOX.at_pos(*pos)
}

pub(crate) trait PressurePlate {
    fn on_entity_collision_pp(&self, args: OnEntityCollisionArgs<'_>) {
        if args.entity.is_spectator() || args.entity.is_ignoring_block_triggers() {
            return;
        }
        let output = self.get_redstone_output(args.block, args.state.id);
        if output == 0 {
            self.update_plate_state(
                args.world,
                args.position,
                args.block,
                args.state,
                output,
                Some(args.entity),
            );
        }
    }

    fn on_state_replaced_pp(&self, args: OnStateReplacedArgs<'_>) {
        if !args.moved && self.get_redstone_output(args.block, args.old_state_id) > 0 {
            args.world.update_neighbors(args.position, None);
            args.world.update_neighbors(&args.position.down(), None);
        }
    }

    fn update_plate_state(
        &self,
        world: &Arc<World>,
        pos: &BlockPos,
        block: &Block,
        state: &BlockState,
        output: u8,
        source: Option<&dyn crate::entity::EntityBase>,
    ) {
        let calc_output = self.calculate_redstone_output(world, block, pos);
        let mut has_output = calc_output > 0;
        if calc_output != output {
            let event = crate::plugin::block::block_redstone::BlockRedstoneEvent::new(
                world.clone(),
                state.id,
                *pos,
                i32::from(output),
                i32::from(calc_output),
            );
            let Some(event) = world.fire_block_event(pos, block, event) else {
                let current_state_id = world.get_block_state_id(pos);
                if Block::from_state_id(current_state_id) == block
                    && self.get_redstone_output(block, current_state_id) > 0
                {
                    world.schedule_block_tick(block, *pos, self.tick_rate(), TickPriority::Normal);
                }
                return;
            };
            let next_output = event.new_current.clamp(0, 15) as u8;
            let state = self.set_redstone_output(block, state, next_output);
            world.set_block_state(pos, state, BlockFlags::NOTIFY_LISTENERS);
            world.update_neighbors(pos, None);
            world.update_neighbors(&pos.down(), None);

            let was_pressed = output > 0;
            // listener output decides the release tick
            let is_pressed = next_output > 0;
            has_output = is_pressed;
            if !is_pressed && was_pressed {
                let (_, click_off) = self.click_sounds(block);
                world.play_block_sound(click_off, SoundCategory::Blocks, *pos);
                world.game_event(source, GameEvent::BlockDeactivate, pos.to_centered_f64());
            } else if is_pressed && !was_pressed {
                let (click_on, _) = self.click_sounds(block);
                world.play_block_sound(click_on, SoundCategory::Blocks, *pos);
                world.game_event(source, GameEvent::BlockActivate, pos.to_centered_f64());
            }
        }
        if has_output {
            world.schedule_block_tick(block, *pos, self.tick_rate(), TickPriority::Normal);
        }
    }

    fn can_pressure_plate_place_at(world: &dyn BlockAccessor, block_pos: &BlockPos) -> bool {
        let down_pos = block_pos.down();
        let floor = world.get_block_state(&down_pos);
        floor.is_side_solid(BlockDirection::Up)
            || crate::block::can_support_center(world, &down_pos, BlockDirection::Up)
    }

    fn get_redstone_output(&self, block: &Block, state: BlockStateId) -> u8;

    fn set_redstone_output(&self, block: &Block, state: &BlockState, output: u8) -> BlockStateId;

    fn calculate_redstone_output(&self, world: &World, block: &Block, pos: &BlockPos) -> u8;

    fn click_sounds(&self, block: &Block) -> (Sound, Sound);

    fn tick_rate(&self) -> u8 {
        20
    }
}
