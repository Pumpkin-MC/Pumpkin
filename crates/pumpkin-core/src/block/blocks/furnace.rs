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
        replacement: Arc<BarrelBlockEntity>,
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
                        self.installed.load(Ordering::Relaxed),
                        "the furnace released experience before dropping its inventory"
                    );
                    self.saw_experience.store(true, Ordering::Relaxed);
                }
                if entity_type == Ok(EntityType::ITEM.id)
                    && !self.installed.swap(true, Ordering::Relaxed)
                {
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
            block::entities::furnace::FurnaceBlockEntity,
            data::VanillaData,
            entity::player::Player,
            net::{ClientPlatform, GameProfile, PlayerConfig},
            plugin::EventPriority,
        };
        use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_inventory::Inventory;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_util::{GameMode, math::position::BlockPos};
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: folder.path().join("world").to_string_lossy().into_owned(),
            allow_nether: false,
            allow_end: false,
            spawn_protection: 0,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing test world")?;
        let pos = BlockPos::new(8, 64, 8);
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
        world.add_block_entity(furnace);

        let replacement = Arc::new(BarrelBlockEntity::new(pos));
        replacement.set_stack(0, ItemStack::new(7, &Item::DIAMOND));
        let handler = Arc::new(ReplaceFurnaceOnDrop {
            replacement: replacement.clone(),
            installed: AtomicBool::new(false),
            saw_experience: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::simulated_player(false)),
            GameProfile {
                id: uuid::Uuid::new_v4(),
                name: "Notch".into(),
                properties: arc_swap::ArcSwap::from_pointee(vec![]),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Creative,
        ));
        assert!(player.break_block(&pos));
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
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn furnace_callback_preserves_the_registered_inventory()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::{
            BlockBehaviour, BlockMetadata, PlacedArgs, blocks::furnace::FurnaceBlock,
            registry::BlockRegistry,
        };
        use pumpkin_data::{Block, BlockId, item::Item, item_stack::ItemStack};
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::Arc;

        struct ObservedFurnace;
        impl BlockMetadata for ObservedFurnace {
            fn ids() -> Box<[BlockId]> {
                FurnaceBlock::ids()
            }
        }
        impl BlockBehaviour for ObservedFurnace {
            fn placed(&self, args: PlacedArgs<'_>) {
                let world = args.world;
                let position = args.position;
                let before = world.get_existing_block_entity(position);
                assert!(before.as_ref().is_some_and(|entity| {
                    entity.clone().get_inventory().is_some_and(|inventory| {
                        inventory.set_stack(0, ItemStack::new(3, &Item::IRON_ORE));
                        true
                    })
                }));
                FurnaceBlock.placed(args);
                let after = world.get_existing_block_entity(position);
                let same_instance = before
                    .zip(after.clone())
                    .is_some_and(|(registered, placed)| Arc::ptr_eq(&registered, &placed));
                let retained_count = after
                    .and_then(crate::block::entities::BlockEntity::get_inventory)
                    .map(|inventory| inventory.get_stack(0))
                    .filter(|stack| stack.get_item() == &Item::IRON_ORE)
                    .map_or(0, |stack| stack.item_count);
                assert_eq!(
                    (same_instance, retained_count),
                    (true, 3),
                    "furnace placement must preserve the registered instance and its inventory"
                );
            }
        }

        let folder = tempfile::tempdir()?;
        let mut world = crate::entity::ai::test_support::world(&folder);
        let mut registry = BlockRegistry::default();
        registry.register(ObservedFurnace);
        Arc::get_mut(&mut world)
            .ok_or("fixture world is already shared")?
            .block_registry = Arc::new(registry);
        let position = BlockPos::new(8, 64, 8);
        let chunk_pos = position.chunk_position();
        let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
        let state = Block::FURNACE.default_state.id;
        world.level.loaded_chunks.insert(chunk_pos, chunk);
        assert!(world.get_existing_block_entity(&position).is_none());

        world.set_block_state(&position, state, BlockFlags::NOTIFY_ALL);
        let placed = world
            .get_existing_block_entity(&position)
            .ok_or("missing placed furnace")?;
        let inventory = placed.get_inventory().ok_or("missing placed inventory")?;
        let stack = inventory.get_stack(0);
        assert_eq!(
            (stack.get_item(), stack.item_count),
            (&Item::IRON_ORE, 3),
            "the placement callback must run and retain the inserted stack"
        );
        world.level.shutdown().await;
        Ok(())
    }
}
