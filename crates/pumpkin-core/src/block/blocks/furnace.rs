use std::sync::Arc;
use std::sync::Mutex;

use crate::block::entities::{PropertyDelegate, furnace_like_block_entity::ExperienceContainer};
use pumpkin_data::{
    BlockStateId, block_properties::FurnaceLikeProperties, screen::WindowType, translation,
};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::{
    furnace_like::furnace_like_screen_handler::FurnaceLikeScreenHandler,
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler},
};
use pumpkin_macros::pumpkin_block;

use crate::block::{
    BlockBehaviour, GetComparatorOutputArgs, GetScreenHandlerFactoryArgs, NormalUseArgs,
    OnPlaceArgs, registry::BlockActionResult,
};

struct FurnaceScreenFactory {
    inventory: Arc<dyn Inventory>,
    property_delegate: Arc<dyn PropertyDelegate>,
    experience_container: Arc<dyn ExperienceContainer>,
}

impl FurnaceScreenFactory {
    fn new(
        inventory: Arc<dyn Inventory>,
        property_delegate: Arc<dyn PropertyDelegate>,
        experience_container: Arc<dyn ExperienceContainer>,
    ) -> Self {
        Self {
            inventory,
            property_delegate,
            experience_container,
        }
    }
}

impl ScreenHandlerFactory for FurnaceScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let concrete_handler = FurnaceLikeScreenHandler::new(
            sync_id,
            player_inventory,
            self.inventory.clone(),
            &self.property_delegate,
            self.experience_container.clone(),
            WindowType::Furnace,
        );

        let concrete_arc = Arc::new(Mutex::new(concrete_handler));

        Some(concrete_arc as SharedScreenHandler)
    }

    fn get_display_name(&self) -> pumpkin_util::text::TextComponent {
        pumpkin_macros::translate_cross!(
            translation::java::CONTAINER_FURNACE,
            translation::bedrock::CONTAINER_FURNACE
        )
    }
}

#[pumpkin_block("minecraft:furnace")]
pub struct FurnaceBlock;

impl BlockBehaviour for FurnaceBlock {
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
                pumpkin_data::statistic::CustomStatistic::InteractWithFurnace as i32,
                1,
            );
            args.player
                .open_handled_screen(factory.as_ref(), Some(*args.position));
        }
        crate::block::registry::BlockActionResult::Success
    }

    fn get_screen_handler_factory(
        &self,
        args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        let block_entity = args.world.get_block_entity(args.position)?;
        let inventory = block_entity.clone().get_inventory()?;
        let property_delegate = block_entity.clone().to_property_delegate()?;
        let experience_container = block_entity.to_experience_container()?;
        Some(Box::new(FurnaceScreenFactory::new(
            inventory,
            property_delegate,
            experience_container,
        )))
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = FurnaceLikeProperties::default(args.block);
        props.facing = args
            .player
            .living_entity
            .entity
            .get_horizontal_facing()
            .opposite();

        props.to_state_id(args.block)
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        crate::block::container_comparator_output(&args)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        block::entities::{BlockEntity, barrel::BarrelBlockEntity},
        plugin::{EventRwHandler, api::events::entity::entity_spawn::EntitySpawnEvent},
        server::Server,
    };
    use pumpkin_data::{Block, entity::EntityType};
    use pumpkin_world::world::BlockFlags;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct ReplaceFurnaceOnDrop {
        furnace: Arc<crate::block::entities::furnace::FurnaceBlockEntity>,
        replacement: Arc<BarrelBlockEntity>,
        player_break: bool,
        installed: AtomicBool,
        saw_experience: AtomicBool,
    }

    impl EventRwHandler<EntitySpawnEvent> for ReplaceFurnaceOnDrop {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            Box::pin(async move {
                let entity_type = event.entity_type.parse::<u16>();
                if entity_type == Ok(EntityType::EXPERIENCE_ORB.id) {
                    assert!(
                        pumpkin_inventory::Inventory::get_stack(self.furnace.as_ref(), 0)
                            .is_empty(),
                        "the furnace released experience before dropping its inventory"
                    );
                    self.saw_experience.store(true, Ordering::Relaxed);
                }
                if entity_type == Ok(EntityType::ITEM.id)
                    && !self.installed.swap(true, Ordering::Relaxed)
                {
                    // The first drop is inventory for players, block loot for Level.destroyBlock.
                    assert_eq!(
                        pumpkin_inventory::Inventory::get_stack(self.furnace.as_ref(), 0)
                            .is_empty(),
                        self.player_break
                    );
                    let pos = self.replacement.get_position();
                    event.world.set_block_state(
                        &pos,
                        Block::BARREL.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                    event.world.add_block_entity(self.replacement.clone());
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn breaking_furnace_drops_its_experience_and_preserves_a_reentrant_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            block::entities::furnace::FurnaceBlockEntity, entity::ai::test_support,
            plugin::EventPriority,
        };
        use pumpkin_data::dimension::Dimension;
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_inventory::Inventory;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_util::{GameMode, math::position::BlockPos};
        use pumpkin_world::chunk::ChunkData;

        for mode in [Some(GameMode::Creative), Some(GameMode::Survival), None] {
            let folder = tempfile::tempdir()?;
            let server = test_support::server(&folder).await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            let pos = BlockPos::new(40, 64, 40);
            let chunk_pos = pos.chunk_position();
            world
                .level
                .loaded_chunks
                .insert(chunk_pos, ChunkData::empty_sync(chunk_pos.x, chunk_pos.y));
            world.set_block_state(
                &pos,
                Block::FURNACE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            let mut recipes = NbtCompound::new();
            recipes.put_int("minecraft:iron_ingot_from_smelting_iron_ore", 10);
            let mut nbt = NbtCompound::new();
            nbt.put_compound("RecipesUsed", recipes);
            let furnace = Arc::new(FurnaceBlockEntity::from_nbt(&nbt, pos));
            furnace.set_stack(0, ItemStack::new(3, &Item::IRON_ORE));
            world.add_block_entity(furnace.clone());

            let replacement = Arc::new(BarrelBlockEntity::new(pos));
            replacement.set_stack(0, ItemStack::new(7, &Item::DIAMOND));
            let handler = Arc::new(ReplaceFurnaceOnDrop {
                furnace,
                replacement: replacement.clone(),
                player_break: mode.is_some(),
                installed: AtomicBool::new(false),
                saw_experience: AtomicBool::new(false),
            });
            server
                .plugin_manager
                .register_blocking(handler.clone(), EventPriority::Normal, None);
            if let Some(mode) = mode {
                let player = server
                    .spawn_simulated_player(
                        &world,
                        "FurnaceBreaker",
                        pos.north().north().to_f64(),
                        mode,
                    )
                    .await?;
                // The random world spawn can put this position inside spawn protection.
                player.set_permission_level(pumpkin_util::PermissionLvl::Four)?;
                player.player().inventory().set_stack_in_hand(
                    pumpkin_util::Hand::Right,
                    ItemStack::new(1, &Item::IRON_PICKAXE),
                );
                assert!(player.player().break_block(&world, &pos));
                player.disconnect().await?;
            } else {
                assert!(
                    world
                        .break_block(&pos, None, BlockFlags::NOTIFY_ALL)
                        .is_some()
                );
            }
            assert!(handler.installed.load(Ordering::Relaxed));
            assert_eq!(world.get_block(&pos), &Block::BARREL);
            let registered: Arc<dyn BlockEntity> = replacement.clone();
            assert!(
                world.is_registered_block_entity(&registered),
                "break removed the replacement barrel"
            );
            assert_eq!(replacement.get_stack(0).get_item(), &Item::DIAMOND);
            assert_eq!(replacement.get_stack(0).item_count, 7);
            assert!(
                handler.saw_experience.load(Ordering::Relaxed),
                "the outgoing furnace lost its experience"
            );
            server.shutdown().await;
        }
        Ok(())
    }
}
