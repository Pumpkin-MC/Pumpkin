use std::sync::{Arc, Mutex, Weak};

use pumpkin_data::{Block, translation};
use pumpkin_inventory::beacon_screen_handler::BeaconScreenHandler;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::text::TextComponent;

use crate::block::entities::{BlockEntity, beacon::BeaconBlockEntity};
use crate::block::registry::BlockActionResult;
use crate::block::{BlockBehaviour, GetScreenHandlerFactoryArgs, NormalUseArgs};
use crate::entity::player::Player;
use crate::world::World;

struct BeaconScreenFactory {
    beacon: Arc<dyn BlockEntity>,
    world: Weak<World>,
}

const MENU_EXTRA_REACH: f64 = 4.0;

impl ScreenHandlerFactory for BeaconScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let beacon = self.beacon.clone();
        let position = beacon.get_position();
        let world = self.world.clone();
        let data = beacon.clone().to_property_delegate()?;
        let handler = BeaconScreenHandler::new(sync_id, player_inventory, data, move |player| {
            let Some(player) = player.as_any().downcast_ref::<Player>() else {
                return false;
            };
            world.upgrade().is_some_and(|world| {
                Arc::ptr_eq(&world, &player.world())
                    && player.can_interact_with_block_at(&position, MENU_EXTRA_REACH)
                    && world.get_block(&position) == &Block::BEACON
                    && world
                        .get_block_entity(&position)
                        .is_some_and(|live| Arc::ptr_eq(&live, &beacon))
            })
        });
        handler
            .can_use(player)
            .then(|| Arc::new(Mutex::new(handler)) as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        pumpkin_macros::translate_cross!(
            translation::java::CONTAINER_BEACON,
            translation::bedrock::CONTAINER_BEACON
        )
    }
}

#[pumpkin_block("minecraft:beacon")]
pub struct BeaconBlock;

impl BlockBehaviour for BeaconBlock {
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        self.get_screen_handler_factory(GetScreenHandlerFactoryArgs {
            server: args.server,
            world: args.world,
            block: args.block,
            position: args.position,
            player: args.player,
        })
        .map_or(BlockActionResult::Fail, |factory| {
            args.player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Custom,
                pumpkin_data::statistic::CustomStatistic::InteractWithBeacon as i32,
                1,
            );
            args.player
                .open_handled_screen(factory.as_ref(), Some(*args.position));
            BlockActionResult::Success
        })
    }

    fn get_screen_handler_factory(
        &self,
        args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        let beacon = args.world.get_block_entity(args.position)?;
        if !beacon.as_any().is::<BeaconBlockEntity>() {
            return None;
        }
        Some(Box::new(BeaconScreenFactory {
            beacon,
            world: Arc::downgrade(args.world),
        }))
    }
}
