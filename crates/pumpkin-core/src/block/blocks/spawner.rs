use std::sync::Arc;

use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;

use crate::{
    block::{BlockBehaviour, ExplodeArgs, OnSyncedBlockEventArgs},
    world::World,
};

#[pumpkin_block("minecraft:spawner")]
pub struct SpawnerBlock;

impl SpawnerBlock {
    pub(crate) fn spawn_after_break(world: &Arc<World>, position: &BlockPos) {
        if world.level_info.load().game_rules.block_drops {
            let xp_count = 15 + rand::random_range(0..15) + rand::random_range(0..15);
            crate::block::pop_experience(world, position, position.to_centered_f64(), xp_count);
        }
    }
}

impl BlockBehaviour for SpawnerBlock {
    fn on_synced_block_event(&self, args: OnSyncedBlockEventArgs<'_>) -> bool {
        args.r#type == 1
    }

    fn explode(&self, args: ExplodeArgs<'_>) {
        if args.explosion.destroys_blocks()
            && args
                .explosion
                .indirect_source()
                .is_some_and(|entity| entity.get_player().is_some())
        {
            Self::spawn_after_break(args.world, args.position);
        }
    }
}
