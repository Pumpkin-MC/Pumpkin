use pumpkin_data::block_properties::SuspiciousSandLikeProperties;
use pumpkin_data::{BlockId, BlockStateId};

use crate::block::blocks::falling::FallingBlock;
use crate::block::entities::brushable_block::BrushableBlockBlockEntity;
use crate::block::{
    BlockBehaviour, BlockMetadata, GetStateForNeighborUpdateArgs, OnPlaceArgs, OnScheduledTickArgs,
    PlacedArgs,
};
use crate::entity::falling::FallingEntity;

pub struct BrushableBlock;

impl BlockMetadata for BrushableBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::SUSPICIOUS_SAND, BlockId::SUSPICIOUS_GRAVEL].into()
    }
}

pub(crate) const TICK_DELAY: u8 = 2;

impl BlockBehaviour for BrushableBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let props = SuspiciousSandLikeProperties::default(args.block);
        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        FallingBlock::placed_with_delay(&args, TICK_DELAY);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        FallingBlock::get_state_for_neighbor_update_with_delay(&args, TICK_DELAY)
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        if let Some(be) = args.world.get_block_entity(args.position)
            && let Some(brush_be) = be.as_any().downcast_ref::<BrushableBlockBlockEntity>()
        {
            brush_be.check_reset(args.world, args.block);
        }

        let (block, state) = args.world.get_block_and_state(&args.position.down());
        if !FallingBlock::can_fall_through(state, block) || args.position.0.y < args.world.min_y {
            return;
        }
        // Vanilla `BrushableBlock.tick`: a falling suspicious block breaks on landing.
        if let Some(falling) =
            FallingEntity::replace_spawn(args.world, *args.position, args.state_id)
        {
            falling.disable_drop();
        }
    }
}
