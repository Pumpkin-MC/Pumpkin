use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, GetStateForNeighborUpdateArgs, NormalUseArgs, OnPlaceArgs, PathComputationType,
    is_exception_for_connection,
};
use crate::item::items::lead::LeadItem;
use crate::world::World;
use pumpkin_data::block_properties::HorizontalFacing;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId, HorizontalFacingExt, tag};
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::tick::TickPriority;

type FenceGateProperties = pumpkin_data::block_properties::OakFenceGateLikeProperties;
type FenceProperties = pumpkin_data::block_properties::OakFenceLikeProperties;

#[pumpkin_block_from_tag("minecraft:fences")]
pub struct FenceBlock;

impl BlockBehaviour for FenceBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut fence_props = FenceProperties::default(args.block);
        fence_props.waterlogged = args.replacing.water_source();

        compute_fence_state(fence_props, args.world, args.block, args.position)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let fence_props = FenceProperties::from_state_id(args.state_id);
        if fence_props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        compute_fence_state(fence_props, args.world, args.block, args.position)
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        LeadItem::bind_player_mobs(args.player, args.world, *args.position)
    }
}

pub fn compute_fence_state(
    mut fence_props: FenceProperties,
    world: &World,
    block: &Block,
    block_pos: &BlockPos,
) -> BlockStateId {
    for direction in BlockDirection::horizontal() {
        let other_block_pos = block_pos.offset(direction.to_offset());
        let (other_block, other_block_state) = world.get_block_and_state(&other_block_pos);

        let connected = connects_to(
            block,
            other_block,
            other_block_state,
            direction.to_block_direction(),
        );
        match direction {
            HorizontalFacing::North => fence_props.north = connected,
            HorizontalFacing::South => fence_props.south = connected,
            HorizontalFacing::West => fence_props.west = connected,
            HorizontalFacing::East => fence_props.east = connected,
        }
    }

    fence_props.to_state_id(block)
}

fn is_same_fence(from: &Block, to: &Block) -> bool {
    to.has_tag(&tag::Block::MINECRAFT_FENCES)
        && (from.has_tag(&tag::Block::MINECRAFT_WOODEN_FENCES)
            == to.has_tag(&tag::Block::MINECRAFT_WOODEN_FENCES))
}

fn connects_to(from: &Block, to: &Block, to_state: &BlockState, direction: BlockDirection) -> bool {
    let same_fence = is_same_fence(from, to);
    let gate = to.has_built_in_tag(&tag::Block::MINECRAFT_FENCE_GATES) && {
        let fence_gate_props = FenceGateProperties::from_state_id(to_state.id);
        BlockDirection::from_cardinal_direction(fence_gate_props.facing).to_axis()
            == direction.rotate_clockwise().to_axis()
    };
    (!is_exception_for_connection(to) && to_state.is_side_solid(direction.opposite()))
        || same_fence
        || gate
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ChangedTags, runs_alone};
    use pumpkin_data::tag::RegistryKey;

    #[test]
    fn fences_connect_to_gates_by_class() {
        if !runs_alone() {
            return;
        }
        let (own, gate) = (&Block::OAK_FENCE, &Block::OAK_FENCE_GATE);
        // The default gate faces north, so it joins its neighbours to the east and west.
        let connects = |to: &Block| connects_to(own, to, to.default_state, BlockDirection::East);
        assert!(connects(gate));
        let _tags = ChangedTags::load(
            RegistryKey::Block,
            &[(
                &tag::Block::MINECRAFT_FENCE_GATES,
                &[Block::TORCH.id.as_u16()],
            )],
        );
        assert!(connects(gate));
        assert!(!connects(&Block::TORCH));
    }

    #[test]
    fn fences_connect_to_what_the_fence_tags_list() {
        if !runs_alone() {
            return;
        }
        let connects = |to: &Block| {
            connects_to(
                &Block::OAK_FENCE,
                to,
                to.default_state,
                BlockDirection::East,
            )
        };
        assert!(!connects(&Block::TORCH));
        let with_torch =
            |tag: &tag::Tag| [tag.built_in_ids(), &[Block::TORCH.id.as_u16()]].concat();
        let _tags = ChangedTags::load(
            RegistryKey::Block,
            &[
                (
                    &tag::Block::MINECRAFT_FENCES,
                    &with_torch(&tag::Block::MINECRAFT_FENCES),
                ),
                (
                    &tag::Block::MINECRAFT_WOODEN_FENCES,
                    &with_torch(&tag::Block::MINECRAFT_WOODEN_FENCES),
                ),
            ],
        );
        assert!(connects(&Block::TORCH));
    }
}
