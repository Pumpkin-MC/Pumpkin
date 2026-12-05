use pumpkin_data::tag::Taggable;
use pumpkin_data::{
    Block, BlockDirection, BlockState, BlockStateId, block_properties::SnowLikeProperties, tag,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::{BlockAccessor, BlockFlags};

use crate::block::{
    BlockBehaviour, BlockIsReplacing, CanPlaceAtArgs, CanUpdateAtArgs,
    GetStateForNeighborUpdateArgs, OnPlaceArgs, PathComputationType, RandomTickArgs,
};

#[pumpkin_block("minecraft:snow")]
pub struct LayeredSnowBlock;

impl BlockBehaviour for LayeredSnowBlock {
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        can_place_at(args.block_accessor, args.position)
    }

    fn can_update_at(&self, args: CanUpdateAtArgs<'_>) -> bool {
        let props = SnowLikeProperties::from_state_id(args.state_id);
        can_update_at_layers(props.layers, args.direction)
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        placement_state(args.block, &args.replacing)
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        // Snow layers melt when lit by block light above level 11,
        // e.g. from a nearby torch.
        if args.world.get_block_light_level(args.position).unwrap_or(0) > 11 {
            args.world
                .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
        }
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if !can_place_at(args.world, args.position) {
            return Block::AIR.default_state.id;
        }
        args.state_id
    }

    fn is_pathfindable(&self, state: &BlockState, computation_type: PathComputationType) -> bool {
        computation_type == PathComputationType::Land
            && SnowLikeProperties::from_state_id(state.id).layers < 5
    }
}

fn can_update_at_layers(layers: u8, direction: BlockDirection) -> bool {
    layers < 8 && direction == BlockDirection::Up
}

fn placement_state(block: &Block, replacing: &BlockIsReplacing) -> BlockStateId {
    if let BlockIsReplacing::Itself(state_id) = replacing {
        let mut props = SnowLikeProperties::from_state_id(*state_id);
        props.layers = (props.layers + 1).min(8);
        return props.to_state_id(block);
    }

    let mut props = SnowLikeProperties::default(block);
    props.layers = 1;
    props.to_state_id(&Block::SNOW)
}

pub(crate) fn can_place_at(block_accessor: &dyn BlockAccessor, position: &BlockPos) -> bool {
    let below_pos = position.down();
    let (below_block, state) = block_accessor.get_block_and_state(&below_pos);

    if below_block.has_tag(&tag::Block::MINECRAFT_CANNOT_SUPPORT_SNOW_LAYER) {
        return false;
    }
    if below_block.has_tag(&tag::Block::MINECRAFT_SUPPORT_OVERRIDE_SNOW_LAYER) {
        return true;
    }

    // Block.isFaceFullSquare(collisionShape, Direction.UP): the collision shape must fully cover
    // the top face, e.g. leaves are not "side solid" but do support snow layers.
    state.get_block_collision_shapes().any(|shape| {
        shape.max.y >= 1.0
            && shape.min.x <= 0.0
            && shape.max.x >= 1.0
            && shape.min.z <= 0.0
            && shape.max.z >= 1.0
    }) || (below_block == &Block::SNOW && SnowLikeProperties::from_state_id(state.id).layers == 8)
}

#[cfg(test)]
mod tests {
    use super::{can_update_at_layers, placement_state};
    use crate::block::BlockIsReplacing;
    use pumpkin_data::{Block, BlockDirection, block_properties::SnowLikeProperties};

    #[test]
    fn first_snow_placement_has_one_layer() {
        let state_id = placement_state(&Block::SNOW, &BlockIsReplacing::None);
        assert_eq!(SnowLikeProperties::from_state_id(state_id).layers, 1);
    }

    #[test]
    fn only_top_face_stacks_snow_in_place() {
        for direction in [
            BlockDirection::Down,
            BlockDirection::North,
            BlockDirection::South,
            BlockDirection::West,
            BlockDirection::East,
        ] {
            assert!(!can_update_at_layers(1, direction));
        }
        assert!(can_update_at_layers(1, BlockDirection::Up));
    }

    #[test]
    fn snow_layers_stack_to_eight_but_not_nine() {
        let mut state_id = placement_state(&Block::SNOW, &BlockIsReplacing::None);
        for layers in 2..=8 {
            assert!(can_update_at_layers(
                SnowLikeProperties::from_state_id(state_id).layers,
                BlockDirection::Up
            ));
            state_id = placement_state(&Block::SNOW, &BlockIsReplacing::Itself(state_id));
            assert_eq!(SnowLikeProperties::from_state_id(state_id).layers, layers);
        }

        assert!(!can_update_at_layers(8, BlockDirection::Up));
        assert_eq!(
            SnowLikeProperties::from_state_id(placement_state(
                &Block::SNOW,
                &BlockIsReplacing::Itself(state_id)
            ))
            .layers,
            8
        );
    }
}
