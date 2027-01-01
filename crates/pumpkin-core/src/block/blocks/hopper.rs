use std::sync::Arc;
use std::sync::Mutex;

use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::entities::BlockEntity;
use crate::block::entities::hopper::{HopperBlockEntity, SUCK_AABB};
use crate::block::{
    GetComparatorOutputArgs, GetScreenHandlerFactoryArgs, OnEntityCollisionArgs,
    OnNeighborUpdateArgs, OnPlaceArgs, PathComputationType, PlacedArgs,
};
use crate::block::{
    registry::BlockActionResult,
    {BlockBehaviour, NormalUseArgs},
};
use crate::entity::player::Player;
use crate::world::World;

use pumpkin_data::block_properties::{FacingHopper, HopperLikeProperties};
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId, translation};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::generic_container_screen_handler::create_hopper;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;
use pumpkin_world::world::BlockFlags;

struct HopperBlockScreenFactory {
    inventory: Arc<dyn Inventory>,
    world: Arc<World>,
}

impl ScreenHandlerFactory for HopperBlockScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        if let Some(hopper) = self.inventory.as_any().downcast_ref::<HopperBlockEntity>() {
            if hopper.has_loot_table() && player.is_spectator() {
                return None;
            }
            let concrete_player = player.as_any().downcast_ref::<Player>();
            hopper.unpack_loot_table_for(&self.world, concrete_player);
        }
        let concrete_handler =
            create_hopper(sync_id, player_inventory, self.inventory.clone(), player);
        let concrete_arc = Arc::new(Mutex::new(concrete_handler));

        Some(concrete_arc as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        pumpkin_macros::translate_cross!(
            translation::java::CONTAINER_HOPPER,
            translation::bedrock::CONTAINER_HOPPER
        )
    }
}

#[pumpkin_block("minecraft:hopper")]
pub struct HopperBlock;

impl BlockBehaviour for HopperBlock {
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let is_hopper = args
            .world
            .get_block_entity(args.position)
            .is_some_and(|entity| entity.as_any().is::<HopperBlockEntity>());
        if let Some(factory) = self.get_screen_handler_factory(GetScreenHandlerFactoryArgs {
            server: args.server,
            world: args.world,
            block: args.block,
            position: args.position,
            player: args.player,
        }) {
            args.player
                .open_handled_screen(factory.as_ref(), Some(*args.position));
        }
        if is_hopper {
            args.player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Custom,
                pumpkin_data::statistic::CustomStatistic::InspectHopper as i32,
                1,
            );
        }

        BlockActionResult::Success
    }

    fn get_screen_handler_factory(
        &self,
        args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        let block_entity = args.world.get_block_entity(args.position)?;
        let inventory = block_entity.get_inventory()?;
        Some(Box::new(HopperBlockScreenFactory {
            inventory,
            world: args.world.clone(),
        }))
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = HopperLikeProperties::default(args.block);
        props.facing = match args.direction {
            BlockDirection::North => FacingHopper::North,
            BlockDirection::East => FacingHopper::East,
            BlockDirection::South => FacingHopper::South,
            BlockDirection::West => FacingHopper::West,
            BlockDirection::Up | BlockDirection::Down => FacingHopper::Down,
        };
        props.enabled = true;
        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if Block::from_state_id(args.old_state_id) != Block::from_state_id(args.state_id) {
            check_powered_state(args.world, args.position, args.state_id, args.block);
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        // Same guard as `RedstoneGateBlock::on_neighbor_update` (abstract_redstone_gate.rs):
        // the block at this position may have already changed since dispatch.
        if args.world.get_block(args.position) != args.block {
            return;
        }
        check_powered_state(
            args.world,
            args.position,
            args.world.get_block_state_id(args.position),
            args.block,
        );
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        let Some(item_entity) = args.entity.get_item_entity() else {
            return;
        };
        if !args
            .entity
            .get_entity()
            .bounding_box
            .load()
            .intersects(&SUCK_AABB.at_pos(*args.position))
        {
            return;
        }
        if item_entity
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            return;
        }
        let Some(entity) = args.world.get_block_entity(args.position) else {
            return;
        };
        let Some(hopper) = entity.as_any().downcast_ref::<HopperBlockEntity>() else {
            return;
        };
        let properties = HopperLikeProperties::from_state_id(args.state.id);
        hopper.try_move_items(properties, args.world, || {
            hopper.pickup_item_entity_action(args.world, item_entity)
        });
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        crate::block::container_comparator_output(&args)
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

fn check_powered_state(world: &Arc<World>, pos: &BlockPos, state_id: BlockStateId, block: &Block) {
    let powered = block_receives_redstone_power(world, pos);
    let mut state = HopperLikeProperties::from_state_id(state_id);
    let was_powered = !state.enabled;
    if powered != was_powered {
        let Some(powered) = crate::block::blocks::redstone::fire_block_redstone_event(
            world,
            *pos,
            state_id,
            was_powered,
            powered,
        ) else {
            return;
        };
        let signal = !powered;
        if signal != state.enabled {
            state.enabled = signal;
            world.set_block_state_if(
                pos,
                state.to_state_id(block),
                BlockFlags::NOTIFY_LISTENERS,
                |current| current == state_id,
            );
        }
    }
}
