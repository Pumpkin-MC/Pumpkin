use crate::block::registry::BlockActionResult;
use crate::block::{BlockBehaviour, GetScreenHandlerFactoryArgs, NormalUseArgs};

use crate::entity::player::Player;
use crate::world::World;
use pumpkin_data::{Block, translation};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_inventory::smithing_table_screen_handler::SmithingTableScreenHandler;
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use std::sync::{Mutex, Weak};

#[pumpkin_block("minecraft:smithing_table")]
pub struct SmithingTableBlock;

impl BlockBehaviour for SmithingTableBlock {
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
                pumpkin_data::statistic::CustomStatistic::InteractWithSmithingTable as i32,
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
        Some(Box::new(SmithingTableScreenFactory {
            recipe_manager,
            world: Arc::downgrade(args.world),
            player: Arc::downgrade(args.player),
            position: *args.position,
        }))
    }
}

struct SmithingTableScreenFactory {
    recipe_manager: Arc<crate::server::recipe::RecipeManager>,
    world: Weak<World>,
    player: Weak<Player>,
    position: BlockPos,
}

impl ScreenHandlerFactory for SmithingTableScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let world = self.world.clone();
        let player = self.player.clone();
        let pos = self.position;
        let handler = SmithingTableScreenHandler::new(
            sync_id,
            player_inventory,
            Some(self.recipe_manager.clone()),
        )
        .with_access_check(move || {
            let (Some(world), Some(player)) = (world.upgrade(), player.upgrade()) else {
                return false;
            };
            Arc::ptr_eq(&player.world(), &world)
                && world.get_block(&pos) == &Block::SMITHING_TABLE
                && player.can_interact_with_block_at(&pos, 4.0)
        });
        let handler: SharedScreenHandler = Arc::new(Mutex::new(handler));
        Some(handler)
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::translate(translation::java::CONTAINER_UPGRADE, [])
    }
}
