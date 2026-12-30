use std::sync::{Arc, atomic::Ordering};

use pumpkin_macros::pumpkin_block;

use crate::block::entities::chiseled_bookshelf::ChiseledBookshelfBlockEntity;
use crate::{
    block::{
        BlockBehaviour, GetComparatorOutputArgs, NormalUseArgs, OnPlaceArgs, OnStateReplacedArgs,
        UseWithItemArgs, registry::BlockActionResult,
    },
    entity::{EntityBase, player::Player},
    world::{World, game_event::GameEventContext},
};
use pumpkin_data::{
    BlockStateId,
    block_properties::ChiseledBookshelfLikeProperties,
    game_event::GameEvent,
    item::Item,
    sound::{Sound, SoundCategory},
    statistic::StatisticCategory,
};
use pumpkin_inventory::{Inventory, screen_handler::InventoryPlayer};
use pumpkin_util::{Hand, math::position::BlockPos};

#[pumpkin_block("minecraft:chiseled_bookshelf")]
pub struct ChiseledBookshelfBlock;

impl ChiseledBookshelfBlock {
    const ROWS: usize = 2;
    const COLUMNS: usize = 3;
}

impl BlockBehaviour for ChiseledBookshelfBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut properties = ChiseledBookshelfLikeProperties::default(args.block);

        // Face in the opposite direction the player is facing
        properties.facing = args.player.get_entity().get_horizontal_facing().opposite();

        properties.to_state_id(args.block)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let Some(entity) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(bookshelf) = entity
            .as_any()
            .downcast_ref::<ChiseledBookshelfBlockEntity>()
        else {
            return BlockActionResult::Pass;
        };
        let state = args.world.get_block_state(args.position);
        let properties = ChiseledBookshelfLikeProperties::from_state_id(state.id);
        let Some(slot) = args
            .hit
            .get_hit_slot(properties.facing, Self::ROWS, Self::COLUMNS)
        else {
            return BlockActionResult::Pass;
        };
        if !Self::is_slot_used(properties, slot) {
            return BlockActionResult::Consume;
        }
        Self::remove_book(args.world, args.player, args.position, bookshelf, slot);
        BlockActionResult::Success
    }

    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        Self::insert_from_hand(&mut args, None)
    }

    fn requires_physical_item_source(&self) -> bool {
        true
    }

    fn use_with_item_from_slot(
        &self,
        mut args: UseWithItemArgs<'_>,
        source_slot: usize,
    ) -> BlockActionResult {
        Self::insert_from_hand(&mut args, Some(source_slot))
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let signal = args
            .world
            .get_block_entity(args.position)
            .and_then(|entity| {
                let bookshelf = entity
                    .as_any()
                    .downcast_ref::<ChiseledBookshelfBlockEntity>()?;
                let slot = bookshelf.last_interacted_slot.load(Ordering::Relaxed);
                u8::try_from(slot.wrapping_add(1)).ok()
            });
        Some(signal.unwrap_or(0))
    }
}

impl ChiseledBookshelfBlock {
    fn insert_from_hand(
        args: &mut UseWithItemArgs<'_>,
        source_slot: Option<usize>,
    ) -> BlockActionResult {
        let Some(entity) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(bookshelf) = entity
            .as_any()
            .downcast_ref::<ChiseledBookshelfBlockEntity>()
        else {
            return BlockActionResult::Pass;
        };
        if !ChiseledBookshelfBlockEntity::accepts_item_type(args.item_stack) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let state = args.world.get_block_state(args.position);
        let properties = ChiseledBookshelfLikeProperties::from_state_id(state.id);
        let Some(slot) = args
            .hit
            .get_hit_slot(properties.facing, Self::ROWS, Self::COLUMNS)
        else {
            return BlockActionResult::Pass;
        };
        if Self::is_slot_used(properties, slot) {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let used_item_id = args.item_stack.item.id;
        let sound = if args.item_stack.get_item() == &Item::ENCHANTED_BOOK {
            Sound::BlockChiseledBookshelfInsertEnchanted
        } else {
            Sound::BlockChiseledBookshelfInsert
        };
        let mode = args.player.gamemode.load();
        let inserted = bookshelf.update_stack(slot, &mut |current| {
            if !current.is_empty() || args.item_stack.is_empty() {
                return false;
            }
            let mut remaining = args.item_stack.clone();
            let book = remaining.split_unless_creative(mode, 1);
            if let Some(source) = source_slot {
                if remaining.is_empty() {
                    remaining.clear();
                }
                if !args.commit_source(source, mode, remaining) {
                    return false;
                }
            } else {
                *args.item_stack = remaining;
            }
            *current = book;
            true
        });
        if !inserted {
            return BlockActionResult::Consume;
        }
        args.player
            .increment_stat(StatisticCategory::Used, i32::from(used_item_id), 1);
        args.world.play_sound(
            sound,
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
        );
        if let Some(source) = source_slot {
            args.player
                .sync_hand_slot(source, args.player.inventory().get_slot(source));
        }
        BlockActionResult::Success
    }

    fn remove_book(
        world: &Arc<World>,
        player: &Player,
        position: &BlockPos,
        entity: &ChiseledBookshelfBlockEntity,
        slot: usize,
    ) {
        let mut stack = entity.remove_stack_specific(slot, 1);

        let sound = if stack.get_item() == &Item::ENCHANTED_BOOK {
            Sound::BlockChiseledBookshelfPickupEnchanted
        } else {
            Sound::BlockChiseledBookshelfPickup
        };

        world.play_sound(sound, SoundCategory::Blocks, &position.to_centered_f64());
        if player.inventory().insert_stack_anywhere(&mut stack) {
            player.sync_inventory_to_client();
        }
        if !stack.is_empty() && !player.has_infinite_materials() {
            player.swing_hand(Hand::Right, true);
            player.drop_or_refund(stack);
        }
        world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            position.to_centered_f64(),
            &GameEventContext::new(Some(player), None),
        );
    }

    const fn is_slot_used(properties: ChiseledBookshelfLikeProperties, slot: usize) -> bool {
        match slot {
            0 => properties.slot_0_occupied,
            1 => properties.slot_1_occupied,
            2 => properties.slot_2_occupied,
            3 => properties.slot_3_occupied,
            4 => properties.slot_4_occupied,
            5 => properties.slot_5_occupied,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::ai::test_support,
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, entity::item_spawn::ItemSpawnEvent},
        },
        server::Server,
    };
    use pumpkin_data::{dimension::Dimension, item_stack::ItemStack};
    use pumpkin_inventory::player::player_inventory::PlayerInventory;
    use pumpkin_nbt::compound::NbtCompound;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_book_drop_refunds_only_the_remainder_after_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        struct ReplaceBook(Arc<ChiseledBookshelfBlockEntity>);
        impl EventRwHandler<ItemSpawnEvent> for ReplaceBook {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut ItemSpawnEvent,
            ) -> BoxFuture<'a, ()> {
                if event.item_name == Item::BOOK.registry_key {
                    self.0
                        .set_stack(0, ItemStack::new(1, &Item::ENCHANTED_BOOK));
                    event.cancelled = true;
                }
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Reader")?;
        let pos = BlockPos::new(8, 64, 8);
        let shelf = Arc::new(ChiseledBookshelfBlockEntity::new(pos));
        server.plugin_manager.register_blocking(
            Arc::new(ReplaceBook(shelf.clone())),
            EventPriority::Normal,
            None,
        );
        shelf.set_stack(0, ItemStack::new(3, &Item::BOOK));
        player
            .inventory()
            .set_stack(0, ItemStack::new(63, &Item::BOOK));
        for slot in 1..PlayerInventory::MAIN_SIZE {
            player
                .inventory()
                .set_stack(slot, ItemStack::new(64, &Item::STONE));
        }
        ChiseledBookshelfBlock::remove_book(&world, &player, &pos, &shelf, 0);
        assert_eq!(player.inventory().count_item(&Item::BOOK), 64);
        assert_eq!(shelf.get_stack(0).get_item(), &Item::ENCHANTED_BOOK);

        let mut tag = NbtCompound::new();
        player.write_custom_nbt(&mut tag);
        let (reloaded, _peer) = test_support::java_sound_recipient(&server, &world, "Reloaded")?;
        reloaded.read_custom_nbt(&tag);
        reloaded.inventory().remove_stack(1);
        for _ in 0..40 {
            reloaded.tick(&server);
        }
        assert_eq!(reloaded.inventory().count_item(&Item::BOOK), 66);
        Ok(())
    }
}
