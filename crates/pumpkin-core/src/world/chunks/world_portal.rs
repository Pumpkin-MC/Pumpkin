//! Gives world generation access to a `World`: block placement rules and mob spawns.

use crate::world::{World, natural_spawner};
use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::{Block, BlockState, BlockStateId, chunk::Biome};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::generation::proto_chunk::GenerationCache;
use pumpkin_world::world::{BlockAccessor, WorldPortalExt};
use std::sync::Arc;

pub struct WorldPortal(pub Arc<World>);

// Pure Beauty :cap:
impl WorldPortalExt for WorldPortal {
    fn can_place_at(
        &self,
        block: &pumpkin_data::Block,
        state: &BlockState,
        block_accessor: &dyn BlockAccessor,
        block_pos: &BlockPos,
    ) -> bool {
        self.0.block_registry.can_place_at(
            None,
            None,
            block_accessor,
            None,
            block,
            state,
            block_pos,
            None,
            None,
        )
    }

    fn mirror(&self, block: &Block, state_id: BlockStateId, mirror: Mirror) -> &'static BlockState {
        self.0.block_registry.mirror(block, state_id, mirror)
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        self.0.block_registry.rotate(block, state_id, rotation)
    }

    fn generate_mob_spawns(
        &self,
        cache: &mut dyn GenerationCache,
        biome: &'static Biome,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Vec<pumpkin_world::generation::entity::GeneratedEntity> {
        natural_spawner::generate_mob_spawns(&self.0, cache, biome, chunk_x, chunk_z)
    }
}
