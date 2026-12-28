use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockId, BlockStateId, fluid::Fluid};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::{BlockAccessor, BlockFlags};

use crate::block::{GetStateForNeighborUpdateArgs, blocks::plant::PlantBlockBase};

use crate::block::{BlockBehaviour, CanPlaceAtArgs, OnEntityCollisionArgs};

#[pumpkin_block("minecraft:lily_pad")]
pub struct LilyPadBlock;

impl BlockBehaviour for LilyPadBlock {
    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        // Vanilla `AbstractBoat`, which `minecraft:boat` lists without the chest boats.
        if args.entity.get_entity().entity_type.boat.is_some() {
            args.world
                .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
        }
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        <Self as PlantBlockBase>::can_place_at(self, args.block_accessor, args.position)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        <Self as PlantBlockBase>::get_state_for_neighbor_update(
            self,
            args.world,
            args.position,
            args.state_id,
        )
    }
}

impl PlantBlockBase for LilyPadBlock {
    fn can_plant_on_top(&self, block_accessor: &dyn BlockAccessor, pos: &BlockPos) -> bool {
        let (block, state) = block_accessor.get_block_and_state(pos);
        let above_state = block_accessor.get_block_state(&pos.up());
        let above_fluid = Fluid::of_block_state(above_state.id);
        let is_source_water = (block == &Block::WATER && state.id == Block::WATER.default_state.id)
            || state.is_waterlogged()
            || matches!(
                block.id,
                BlockId::KELP
                    | BlockId::KELP_PLANT
                    | BlockId::SEAGRASS
                    | BlockId::TALL_SEAGRASS
                    | BlockId::BUBBLE_COLUMN
            );
        (is_source_water || block.has_tag(&tag::Block::MINECRAFT_SUPPORTS_LILY_PAD))
            && *above_fluid == Fluid::EMPTY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::Entity;
    use crate::test_support::{ChangedTags, TestServer, runs_alone};
    use pumpkin_data::{
        dimension::Dimension,
        entity::EntityType,
        tag::{self, RegistryKey},
    };
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn only_boats_break_a_lily_pad() {
        if !runs_alone() {
            return;
        }
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let _tags = ChangedTags::load(
            RegistryKey::EntityType,
            &[(&tag::EntityType::MINECRAFT_BOAT, &[EntityType::PIG.id])],
        );
        for (entity_type, breaks) in [
            (&EntityType::OAK_BOAT, true),
            (&EntityType::BAMBOO_CHEST_RAFT, true),
            (&EntityType::PIG, false),
        ] {
            world.set_block_state(&pos, Block::LILY_PAD.default_state.id, BlockFlags::empty());
            let (block, state) = world.get_block_and_state(&pos);
            let entity = Entity::new(world.clone(), pos.to_f64(), entity_type);
            LilyPadBlock.on_entity_collision(OnEntityCollisionArgs {
                server: &server,
                world: &world,
                block,
                state,
                position: &pos,
                entity: &entity,
            });
            let broken = world.get_block(&pos) != &Block::LILY_PAD;
            assert_eq!(broken, breaks, "{}", entity_type.resource_name);
        }
    }
}
