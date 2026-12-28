use pumpkin_data::{
    BlockDirection, BlockStateId,
    block_properties::CandleLikeProperties,
    entity::EntityPose,
    fluid::Fluid,
    game_event::GameEvent,
    sound::{Sound, SoundCategory},
};
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockAccessor;
use pumpkin_world::world::BlockFlags;

use crate::{
    block::{
        BlockBehaviour, BlockIsReplacing, CanPlaceAtArgs, CanUpdateAtArgs, ExplodeArgs,
        GetStateForNeighborUpdateArgs, OnPlaceArgs, OnProjectileHitArgs, UseWithItemArgs,
        can_support_center, registry::BlockActionResult,
    },
    entity::EntityBase,
};

#[pumpkin_block_from_tag("minecraft:candles")]
pub struct CandleBlock;

impl BlockBehaviour for CandleBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        if let BlockIsReplacing::Itself(state_id) = args.replacing {
            let mut properties = CandleLikeProperties::from_state_id(state_id);
            if properties.candles < 4 {
                properties.candles += 1;
            }
            return properties.to_state_id(args.block);
        }

        let mut properties = CandleLikeProperties::default(args.block);
        properties.waterlogged = args.replacing.water_source();
        properties.to_state_id(args.block)
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let mut properties = CandleLikeProperties::from_state_id(state_id);

        if args.item_stack.is_empty() && args.player.may_build() && properties.lit {
            properties.lit = false;
            args.world.set_block_state(
                args.position,
                properties.to_state_id(args.block),
                BlockFlags::NOTIFY_ALL,
            );
            args.world.play_sound(
                Sound::BlockCandleExtinguish,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
            );
            args.world.game_event(
                Some(args.player.as_ref()),
                GameEvent::BlockChange,
                args.position.to_centered_f64(),
            );
            return BlockActionResult::Success;
        }

        BlockActionResult::PassToDefaultBlockAction
    }

    fn on_projectile_hit(&self, args: OnProjectileHitArgs<'_>) {
        let mut properties = CandleLikeProperties::from_state_id(args.state.id);
        if args.projectile.is_on_fire() && !properties.waterlogged && !properties.lit {
            properties.lit = true;
            args.world.set_block_state(
                args.position,
                properties.to_state_id(args.block),
                BlockFlags::NOTIFY_ALL,
            );
        }
    }

    fn explode(&self, args: ExplodeArgs<'_>) {
        if !args.explosion.can_trigger_blocks(args.world) {
            return;
        }
        let (current_block, current_state) = args.world.get_block_and_state(args.position);
        if current_block != args.block {
            return;
        }
        let mut properties = CandleLikeProperties::from_state_id(current_state.id);
        if properties.lit {
            properties.lit = false;
            args.world.set_block_state(
                args.position,
                properties.to_state_id(args.block),
                BlockFlags::NOTIFY_ALL,
            );
            args.world.play_sound(
                Sound::BlockCandleExtinguish,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
            );
            args.world.emit_game_event(
                GameEvent::BlockChange.name(),
                args.position.to_centered_f64(),
            );
        }
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        can_place_at(args.block_accessor, args.position)
    }

    fn can_update_at(&self, args: CanUpdateAtArgs<'_>) -> bool {
        let b = BlockAccessor::get_block(args.world, args.position);
        args.player.get_entity().pose.load() != EntityPose::Crouching
            && CandleLikeProperties::from_state_id(args.state_id).candles < 4
            && args.block.id == b.id
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let properties = CandleLikeProperties::from_state_id(args.state_id);
        if properties.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }
}

fn can_place_at(block_accessor: &dyn BlockAccessor, position: &BlockPos) -> bool {
    can_support_center(block_accessor, &position.down(), BlockDirection::Up)
}
