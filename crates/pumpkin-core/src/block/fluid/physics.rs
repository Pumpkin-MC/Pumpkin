use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockDirection, BlockState, tag};

/// Check if a specific block can be replaced by fluid spreading.
#[must_use]
pub fn can_be_replaced(block: &Block) -> bool {
    // Waterloggable blocks and kelp/seagrass/tall seagrass can't be replaced by fluid spreading.
    if block.is_waterloggable()
        || block == &Block::KELP
        || block == &Block::KELP_PLANT
        || block == &Block::SEAGRASS
        || block == &Block::TALL_SEAGRASS
    {
        return false;
    }
    block.has_tag(&tag::Block::MINECRAFT_WASHED_AWAY_BY_FLUIDS)
}

/// Check if the touching sides of two blocks leave a gap for fluid.
#[must_use]
pub fn can_pass_through_wall(
    direction: BlockDirection,
    source: &BlockState,
    target: &BlockState,
) -> bool {
    if source.is_full_cube() || target.is_full_cube() {
        return false;
    }
    if source.collision_shapes.is_empty() && target.collision_shapes.is_empty() {
        return true;
    }

    // Mirrored, so the side of the target that touches the source lies on the same face.
    let axis = direction.to_axis().into();
    let mirrored = target.get_block_collision_shapes().map(|mut shape| {
        let min = 1.0 - shape.max.get_axis(axis);
        shape.max.set_axis(axis, 1.0 - shape.min.get_axis(axis));
        shape.min.set_axis(axis, min);
        shape
    });
    !BlockState::collision_shape_is_face_full(
        source.get_block_collision_shapes().chain(mirrored),
        direction,
    )
}
