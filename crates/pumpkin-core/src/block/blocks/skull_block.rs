use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::{
    BlockBehaviour, BlockMetadata, OnNeighborUpdateArgs, OnPlaceArgs, PathComputationType,
};
use crate::entity::EntityBase;
use pumpkin_data::block_properties::{
    SkeletonSkullLikeProperties, SkeletonWallSkullLikeProperties,
};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockState, BlockStateId};
use pumpkin_world::world::BlockFlags;

pub struct SkullBlock;

const fn get_wall_skull_block(standing_block: &Block) -> &Block {
    match standing_block.id {
        BlockId::SKELETON_SKULL => &Block::SKELETON_WALL_SKULL,
        BlockId::WITHER_SKELETON_SKULL => &Block::WITHER_SKELETON_WALL_SKULL,
        BlockId::PLAYER_HEAD => &Block::PLAYER_WALL_HEAD,
        BlockId::ZOMBIE_HEAD => &Block::ZOMBIE_WALL_HEAD,
        BlockId::CREEPER_HEAD => &Block::CREEPER_WALL_HEAD,
        BlockId::PIGLIN_HEAD => &Block::PIGLIN_WALL_HEAD,
        BlockId::DRAGON_HEAD => &Block::DRAGON_WALL_HEAD,
        _ => standing_block,
    }
}

impl BlockMetadata for SkullBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::SKELETON_SKULL,
            BlockId::SKELETON_WALL_SKULL,
            BlockId::PLAYER_HEAD,
            BlockId::PLAYER_WALL_HEAD,
            BlockId::ZOMBIE_HEAD,
            BlockId::ZOMBIE_WALL_HEAD,
            BlockId::CREEPER_HEAD,
            BlockId::CREEPER_WALL_HEAD,
            BlockId::PIGLIN_HEAD,
            BlockId::PIGLIN_WALL_HEAD,
            BlockId::DRAGON_HEAD,
            BlockId::DRAGON_WALL_HEAD,
        ]
        .into()
    }
}

impl BlockBehaviour for SkullBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let powered = block_receives_redstone_power(args.world, args.position);

        let directions = super::vine::get_nearest_looking_directions(
            args.player,
            *args.position == args.place_context.clicked_pos,
            args.place_context.clicked_face,
        );
        // StandingAndWallBlockItem tries the same wall state at every horizontal slot.
        if directions.iter().find(|dir| **dir != BlockDirection::Up) != Some(&BlockDirection::Down)
            && let Some(facing) = directions.into_iter().find_map(|dir| {
                let facing = dir.opposite().to_horizontal_facing()?;
                let support = args.position.offset(dir.to_offset());
                let (block, state) = args.world.get_block_and_state_id(&support);
                (!crate::block::placement::can_replace_with_other_block(
                    block,
                    BlockState::from_id(state),
                ))
                .then_some(facing)
            })
        {
            return SkeletonWallSkullLikeProperties { facing, powered }
                .to_state_id(get_wall_skull_block(args.block));
        }
        SkeletonSkullLikeProperties {
            powered,
            rotation: args.player.get_entity().get_rotation_16(),
        }
        .to_state_id(args.block)
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state = args.world.get_block_state_id(args.position);
        let powered = block_receives_redstone_power(args.world, args.position);
        if let Some(updated) = args
            .block
            .with_property(state, pumpkin_data::Property::Powered(powered))
            && state != updated
        {
            args.world
                .set_block_state(args.position, updated, BlockFlags::NOTIFY_LISTENERS);
        }
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}
