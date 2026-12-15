use std::sync::Arc;

use pumpkin_data::{
    Block, BlockId, BlockState, BlockStateId, Rotation,
    block_properties::{Axis, PaleOakWoodLikeProperties},
    entity::{EntityStatus, EntityType},
    item_stack::ItemStack,
    tag,
};
use pumpkin_protocol::bedrock::packets::server::actor_event::ActorEventID;
use pumpkin_util::{Difficulty, math::position::BlockPos};
use uuid::Uuid;

use crate::{
    block::{BlockBehaviour, BlockMetadata, OnPlaceArgs},
    entity::r#type::from_type,
    world::World,
};

pub struct InfestedBlock;

impl InfestedBlock {
    pub(crate) fn infested_state_by_host(state: &BlockState) -> Option<BlockStateId> {
        let block = state.id.to_block();
        let infested = block.id.infested_by_host()?.to_block();
        Some(infested.with_properties_of(block, state.id))
    }

    pub(crate) fn host_state_by_infested(state: &BlockState) -> Option<BlockStateId> {
        let block = state.id.to_block();
        let host = block.id.host_by_infested()?.to_block();
        Some(host.with_properties_of(block, state.id))
    }

    pub(crate) fn spawn_after_break(world: &Arc<World>, pos: &BlockPos, tool: &ItemStack) {
        let kind = &EntityType::SILVERFISH;
        let info = world.level_info.load();
        if !info.game_rules.block_drops
            || (!kind.allowed_in_peaceful && info.difficulty == Difficulty::Peaceful)
            || tool.has_enchantment_tag(&tag::Enchantment::MINECRAFT_PREVENTS_INFESTED_SPAWNS)
        {
            return;
        }

        let silverfish = from_type(kind, pos.to_f64(), world, Uuid::new_v4());
        if world.spawn_entity(silverfish.clone()) {
            world.broadcast_entity_event(
                silverfish.get_entity(),
                EntityStatus::SilverfishMergeAnim,
                ActorEventID::SilverfishMergeAnimation,
            );
        }
    }
}

impl BlockMetadata for InfestedBlock {
    fn ids() -> Box<[BlockId]> {
        BlockId::INFESTED_BLOCKS.into()
    }
}

impl BlockBehaviour for InfestedBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        if args.block == &Block::INFESTED_DEEPSLATE {
            let mut props = PaleOakWoodLikeProperties::default(args.block);
            props.axis = args.direction.to_axis();
            props.to_state_id(args.block)
        } else {
            args.block.default_state.id
        }
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        if block == &Block::INFESTED_DEEPSLATE {
            let mut props = PaleOakWoodLikeProperties::from_state_id(state_id);
            if matches!(
                rotation,
                Rotation::Clockwise90 | Rotation::CounterClockwise90
            ) {
                props.axis = match props.axis {
                    Axis::X => Axis::Z,
                    Axis::Z => Axis::X,
                    Axis::Y => Axis::Y,
                };
            }
            BlockState::from_id(props.to_state_id(block))
        } else {
            BlockState::from_id(state_id)
        }
    }
}
