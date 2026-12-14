use pumpkin_data::{
    Block, BlockId, BlockState, BlockStateId,
    block_properties::Axis,
    entity::EntityType,
    tag::{self, Taggable},
};
use pumpkin_util::{Difficulty, math::position::BlockPos};
use std::sync::Arc;

use crate::block::entities::skull::SkullBlockEntity;
use crate::{
    block::{
        BlockBehaviour, BlockMetadata, OnNeighborUpdateArgs, OnPlaceArgs, PathComputationType,
        PlacedArgs, PlayerPlacedArgs,
        blocks::{carved_pumpkin::SummonPattern, skull_block::SkullBlock},
    },
    entity::{Entity, boss::wither::WitherEntity},
    world::World,
};

const WITHER_BASE: [&str; 3] = ["   ", "###", "~#~"];
const WITHER_FULL: [&str; 3] = ["^^^", "###", "~#~"];

fn find_pattern(
    world: &World,
    pos: &BlockPos,
    rows: &'static [&'static str],
) -> Option<SummonPattern> {
    SummonPattern::find(pos, rows, |cell, pos| {
        if cell == b' ' {
            return true;
        }
        let Some(state) = world.get_block_state_if_loaded(pos) else {
            return false;
        };
        let block = Block::from_state_id(state.id);
        match cell {
            b'^' => {
                block == &Block::WITHER_SKELETON_SKULL
                    || block == &Block::WITHER_SKELETON_WALL_SKULL
            }
            b'#' => block.has_tag(&tag::Block::MINECRAFT_WITHER_SUMMON_BASE_BLOCKS),
            b'~' => state.is_air(),
            _ => false,
        }
    })
}

pub(super) fn can_spawn_wither(world: &World, pos: &BlockPos) -> bool {
    pos.0.y >= world.min_y + 2
        && world.level_info.load().difficulty != Difficulty::Peaceful
        && find_pattern(world, pos, &WITHER_BASE).is_some()
}

pub(super) fn check_spawn(world: &Arc<World>, pos: &BlockPos) {
    if pos.0.y < world.min_y
        || world.level_info.load().difficulty == Difficulty::Peaceful
        || world.get_block_entity(pos).is_none()
    {
        return;
    }
    let Some(pattern) = find_pattern(world, pos, &WITHER_FULL) else {
        return;
    };
    let base = pattern.block_pos(1, 2);
    let mut spawn_pos = base.to_centered_f64();
    spawn_pos.y = f64::from(base.0.y) + 0.55;
    let entity = Entity::new(world.clone(), spawn_pos, &EntityType::WITHER);
    let yaw = if pattern.forwards.to_axis() == Axis::X {
        0.0
    } else {
        90.0
    };
    entity.set_rotation(yaw, 0.0);
    entity.body_yaw.store(yaw);
    let wither = WitherEntity::new(entity);
    wither.make_invulnerable();
    pattern.spawn(world, wither, 50.0);
}

pub struct WitherSkeletonSkullBlock;

impl BlockMetadata for WitherSkeletonSkullBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::WITHER_SKELETON_SKULL,
            BlockId::WITHER_SKELETON_WALL_SKULL,
        ]
        .into()
    }
}

impl BlockBehaviour for WitherSkeletonSkullBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        SkullBlock::on_place(&SkullBlock, args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        args.world
            .add_block_entity(Arc::new(SkullBlockEntity::new(*args.position)));
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        check_spawn(args.world, args.position);
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        SkullBlock::on_neighbor_update(&SkullBlock, args);
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}
