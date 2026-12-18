use pumpkin_data::BlockStateId;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockDirection, tag};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::{BlockAccessor, BlockFlags};

use crate::block::{BlockBehaviour, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, PlacedArgs};

use super::FireBlockBase;
use crate::block::OnEntityCollisionArgs;

#[pumpkin_block("minecraft:soul_fire")]
pub struct SoulFireBlock;

impl SoulFireBlock {
    #[must_use]
    pub fn is_soul_base(block: &Block) -> bool {
        block.has_tag(&tag::Block::MINECRAFT_SOUL_FIRE_BASE_BLOCKS)
    }

    #[must_use]
    pub fn can_survive_at(block_accessor: &dyn BlockAccessor, pos: &BlockPos) -> bool {
        let down = pos.down();
        let (block, state) = block_accessor.get_block_and_state(&down);
        Self::is_soul_base(block) && state.is_side_solid(BlockDirection::Up)
    }
}

impl BlockBehaviour for SoulFireBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        if args.old_state_id == args.state_id {
            // Already a soul fire
            return;
        }

        // Vanilla `BaseFireBlock.onPlace` (inherited by `SoulFireBlock`) removes fire that
        // cannot survive at the placement position. Without this, soul fire placed on an
        // invalid position would persist and later reappear after being extinguished.
        if !self.can_place_at(CanPlaceAtArgs {
            server: None,
            world: Some(args.world),
            block_accessor: args.world.as_ref(),
            block: &Block::SOUL_FIRE,
            state: Block::SOUL_FIRE.default_state,
            position: args.position,
            direction: None,
            player: None,
            use_item_on: None,
        }) {
            args.world.set_block_state(
                args.position,
                Block::AIR.default_state.id,
                BlockFlags::NOTIFY_NEIGHBORS,
            );
            return;
        }
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        FireBlockBase::apply_fire_collision(&args, true);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if !Self::can_survive_at(args.world, args.position) {
            return Block::AIR.default_state.id;
        }

        args.state_id
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        Self::can_survive_at(args.block_accessor, args.position)
    }
}
