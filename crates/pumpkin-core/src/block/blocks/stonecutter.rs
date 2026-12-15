use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, GetScreenHandlerFactoryArgs, NormalUseArgs, OnPlaceArgs, PathComputationType,
};

use pumpkin_data::block_properties::WallTorchLikeProperties;
use pumpkin_data::{BlockState, BlockStateId, translation};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use std::sync::Mutex;

use pumpkin_inventory::stonecutter_screen_handler::StonecutterScreenHandler;

#[pumpkin_block("minecraft:stonecutter")]
pub struct StonecutterBlock;

impl BlockBehaviour for StonecutterBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = WallTorchLikeProperties::default(args.block);
        props.facing = args
            .player
            .living_entity
            .entity
            .get_horizontal_facing()
            .opposite();
        props.to_state_id(args.block)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(factory) = self.get_screen_handler_factory(GetScreenHandlerFactoryArgs {
            server: args.server,
            world: args.world,
            block: args.block,
            position: args.position,
            player: args.player,
        }) {
            args.player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Custom,
                pumpkin_data::statistic::CustomStatistic::InteractWithStonecutter as i32,
                1,
            );
            args.player
                .open_handled_screen(factory.as_ref(), Some(*args.position));
        }

        BlockActionResult::Success
    }

    fn get_screen_handler_factory(
        &self,
        args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        let recipe_manager = args.server.recipe_manager.clone();
        Some(Box::new(StonecutterScreenFactory(recipe_manager)))
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

struct StonecutterScreenFactory(Arc<crate::server::recipe::RecipeManager>);

impl ScreenHandlerFactory for StonecutterScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let handler: SharedScreenHandler = Arc::new(Mutex::new(StonecutterScreenHandler::new(
            sync_id,
            player_inventory,
            Some(self.0.clone()),
        )));
        Some(handler)
    }

    fn get_display_name(&self) -> TextComponent {
        pumpkin_macros::translate_cross!(
            translation::java::CONTAINER_STONECUTTER,
            translation::bedrock::CONTAINER_STONECUTTER
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::ai::test_support::{java_sound_recipient, server},
        plugin::{
            BoxFuture, EventPriority, EventRwHandler, api::events::inventory::InventoryOpenEvent,
        },
        server::Server,
    };
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
    use pumpkin_inventory::inventory::Inventory;

    struct OpenStonecutter;

    impl EventRwHandler<InventoryOpenEvent> for OpenStonecutter {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut InventoryOpenEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let player = &event.player;
                player.increment_screen_handler_sync_id();
                let handler = StonecutterScreenHandler::new(
                    player
                        .screen_handler_sync_id
                        .load(std::sync::atomic::Ordering::Relaxed),
                    player.inventory(),
                    None,
                );
                handler
                    .input_inventory
                    .set_stack(0, ItemStack::new(3, &Item::STONE));
                player.open_handled_screen_direct(
                    Arc::new(Mutex::new(handler)),
                    &TextComponent::empty(),
                );
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reopened_screen_returns_stonecutter_input_before_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "StonecutterTest")?;
        server.plugin_manager.register_blocking(
            Arc::new(OpenStonecutter),
            EventPriority::Normal,
            None,
        );
        let factory = StonecutterScreenFactory(server.recipe_manager.clone());
        let installed = player.open_handled_screen(&factory, None);
        assert_eq!(player.inventory().count_item(&Item::STONE), 3);
        let current = player.current_screen_handler.lock().unwrap().clone();
        assert_eq!(installed, Some(current.lock().unwrap().sync_id()));
        server.shutdown().await;
        Ok(())
    }
}
