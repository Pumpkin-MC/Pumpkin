use pumpkin_macros::pumpkin_block;

use crate::block::entities::end_gateway::EndGatewayBlockEntity;
use crate::block::{BlockBehaviour, OnEntityCollisionArgs, OnSyncedBlockEventArgs};

#[pumpkin_block("minecraft:end_gateway")]
pub struct EndGatewayBlock;

impl BlockBehaviour for EndGatewayBlock {
    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        if let Some(player) = args.entity.get_player() {
            player.on_inside_end_portal(args.state.id);
        } else if args.entity.get_entity().entity_type
            == &pumpkin_data::entity::EntityType::ENDER_PEARL
            && let Some(owner) = args.entity.get_owner_entity()
            && let Some(player) = owner.get_player()
        {
            player.on_inside_end_portal(args.state.id);
        }
        let Some(block_entity) = args.world.get_block_entity(args.position) else {
            return;
        };
        let Some(end_gateway) = block_entity
            .as_any()
            .downcast_ref::<EndGatewayBlockEntity>()
        else {
            return;
        };

        if end_gateway.is_cooling_down() {
            return;
        }

        if args.entity.get_entity().try_use_portal(
            args.entity,
            args.world.clone(),
            *args.position,
            crate::world::portal::PortalType::EndGateway,
        ) {
            end_gateway.trigger_cooldown(args.world, *args.position);
        }
    }

    fn on_synced_block_event(&self, args: OnSyncedBlockEventArgs<'_>) -> bool {
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && let Some(end_gateway) = block_entity
                .as_any()
                .downcast_ref::<EndGatewayBlockEntity>()
        {
            end_gateway.trigger_event(args.r#type, args.data)
        } else {
            args.r#type == EndGatewayBlockEntity::EVENT_COOLDOWN
        }
    }
}
