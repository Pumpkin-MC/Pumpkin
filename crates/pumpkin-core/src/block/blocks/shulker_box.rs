use std::sync::Arc;
use std::sync::Mutex;

use crate::block::{
    GetComparatorOutputArgs, GetScreenHandlerFactoryArgs, OnPlaceArgs, OnSyncedBlockEventArgs,
};
use crate::block::{
    registry::BlockActionResult,
    {BlockBehaviour, NormalUseArgs},
};

use super::chests::unpack_loot_table;
use crate::block::entities::BlockEntity;
use crate::block::entities::shulker_box::ShulkerBoxBlockEntity;
use crate::entity::mob::shulker::ShulkerEntity;
use crate::entity::player::Player;
use crate::world::World;
use pumpkin_data::block_properties::ShulkerBoxProperties;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::translation;
use pumpkin_data::{Block, BlockDirection, BlockStateId, FacingExt};
use pumpkin_inventory::generic_container_screen_handler::create_shulker_box;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;

struct ShulkerBoxScreenFactory {
    world: Arc<World>,
    entity: Arc<dyn BlockEntity>,
}

impl ScreenHandlerFactory for ShulkerBoxScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        if player.is_spectator() && self.entity.has_loot_table() {
            return None;
        }
        // A locked box never gets here, so it stays packed like in vanilla.
        unpack_loot_table(
            &self.world,
            &self.entity,
            player.as_any().downcast_ref::<Player>(),
        );
        if !self
            .world
            .still_has_block_entity(&self.entity.get_position(), Some(&self.entity))
        {
            return None;
        }
        let inventory = self.entity.clone().get_inventory()?;
        let mut handler = create_shulker_box(sync_id, player_inventory, inventory, player);
        let entity = self.entity.clone();
        handler.validity_check = Some(Box::new(move |player| {
            player
                .as_any()
                .downcast_ref::<Player>()
                .is_some_and(|player| entity.still_valid_for(player))
        }));
        let screen_handler_arc = Arc::new(Mutex::new(handler));

        Some(screen_handler_arc as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        pumpkin_macros::translate_cross!(
            translation::java::CONTAINER_SHULKERBOX,
            translation::bedrock::CONTAINER_SHULKERBOX
        )
    }
}

#[pumpkin_block_from_tag("minecraft:shulker_boxes")]
pub struct ShulkerBoxBlock;

type EndRodLikeProperties = pumpkin_data::block_properties::EndRodLikeProperties;

impl BlockBehaviour for ShulkerBoxBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = EndRodLikeProperties::default(args.block);
        props.facing = args.direction.to_facing().opposite();
        props.to_state_id(args.block)
    }

    fn on_synced_block_event(&self, args: OnSyncedBlockEventArgs<'_>) -> bool {
        if args.r#type == ShulkerBoxBlockEntity::OPEN_ANIMATION_EVENT_TYPE
            && let Some(entity) = args.world.get_block_entity(args.position)
            && let Some(shulker_box) = entity.as_any().downcast_ref::<ShulkerBoxBlockEntity>()
        {
            shulker_box.trigger_event(args.world, args.data);
            return true;
        }
        false
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if !Self::can_open(args.world, args.position) {
            return BlockActionResult::Success;
        }

        if let Some(factory) = self.get_screen_handler_factory(GetScreenHandlerFactoryArgs {
            server: args.server,
            world: args.world,
            block: args.block,
            position: args.position,
            player: args.player,
        }) && args
            .player
            .open_handled_screen(factory.as_ref(), Some(*args.position))
            .is_some()
        {
            args.player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Custom,
                pumpkin_data::statistic::CustomStatistic::OpenShulkerBox as i32,
                1,
            );
            crate::entity::mob::piglin_ai::PiglinAi::anger_nearby_piglins(
                args.world,
                args.player,
                true,
            );
        }

        BlockActionResult::Success
    }

    fn get_screen_handler_factory(
        &self,
        args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        Some(Box::new(ShulkerBoxScreenFactory {
            world: args.world.clone(),
            entity: args.world.get_block_entity(args.position)?,
        }))
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let entity = args.world.get_block_entity(args.position)?;
        unpack_loot_table(args.world, &entity, None);
        crate::block::container_comparator_output(&args)
    }
}

impl ShulkerBoxBlock {
    const LID_OPEN_PROGRESS: f32 = 0.5;
    const LID_OPEN_INSET: f64 = 1.0E-6;

    /// Whether a creative player gets a drop, asked before the break event so it doesn't roll loot yet.
    pub(crate) fn has_creative_drop(world: &World, position: &BlockPos, block: &Block) -> bool {
        block.has_built_in_tag(&tag::Block::MINECRAFT_SHULKER_BOXES)
            && world.get_block_entity(position).is_some_and(|entity| {
                entity.has_loot_table()
                    || entity
                        .get_inventory()
                        .is_some_and(|inventory| !inventory.is_empty())
            })
    }

    /// Vanilla `playerWillDestroy`: a creative player gets the box with its contents, unless it is empty.
    /// The stack is empty when the loot rolled nothing, so the block loot doesn't drop a box either.
    pub(crate) fn creative_drop_stack(
        world: &World,
        position: &BlockPos,
        block: &Block,
    ) -> Option<ItemStack> {
        if !block.has_built_in_tag(&tag::Block::MINECRAFT_SHULKER_BOXES) {
            return None;
        }
        let entity = world.get_block_entity(position)?;
        let packed = entity.has_loot_table();
        unpack_loot_table(world, &entity, None);
        // Still packed when a `LootGenerateEvent` handler of this box breaks it, the item keeps the table.
        if !entity.has_loot_table() && entity.clone().get_inventory()?.is_empty() {
            return packed.then(|| ItemStack::EMPTY.clone());
        }
        let mut stack = ItemStack::new(1, Item::from_id(block.item_id)?);
        entity.collect_item_components(&mut stack);
        Some(stack)
    }

    /// Vanilla `playerWillDestroy`: everyone else gets the loot rolled with their luck.
    pub(crate) fn player_will_destroy(
        world: &World,
        position: &BlockPos,
        block: &Block,
        player: &Player,
    ) {
        if !player.is_creative()
            && block.has_built_in_tag(&tag::Block::MINECRAFT_SHULKER_BOXES)
            && let Some(entity) = world.get_block_entity(position)
        {
            unpack_loot_table(world, &entity, Some(player));
        }
    }

    fn can_open(world: &World, position: &BlockPos) -> bool {
        if let Some(block_entity) = world.get_block_entity(position)
            && let Some(shulker_box) = block_entity
                .as_any()
                .downcast_ref::<ShulkerBoxBlockEntity>()
            && !shulker_box.is_closed()
        {
            return true;
        }

        let state = world.get_block_state(position);
        let facing = ShulkerBoxProperties::from_state_id(state.id)
            .facing
            .to_block_direction();
        let lid_open_bounding_box = Self::lid_open_bounding_box(position, facing);

        world.no_block_collision(lid_open_bounding_box)
            && world.no_entity_collision(None, lid_open_bounding_box)
    }

    /// Vanilla `Shulker.getProgressDeltaAabb(1.0, facing, 0.0, 0.5, bottom center)`:
    /// the half of the neighbouring block the lid opens into.
    fn lid_open_bounding_box(position: &BlockPos, facing: BlockDirection) -> BoundingBox {
        ShulkerEntity::progress_aabb(1.0, facing, 0.0, Self::LID_OPEN_PROGRESS, position.to_f64())
            .contract_all(Self::LID_OPEN_INSET)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::blocks::snow;
    use crate::block::entities::hopper::HopperBlockEntity;
    use crate::block::{entity_can_stand_on, is_collision_shape_full_block, is_face_sturdy};
    use crate::data::datapack::loot_table_loader::parse_loot_table;
    use crate::entity::ai::test_support;
    use crate::plugin::api::events::world::loot_generate::LootGenerateEvent;
    use crate::plugin::{BoxFuture, EventPriority, EventRwHandler};
    use crate::server::Server;
    use crate::world::loot::{LootContextParameters, generate_dynamic_loot_with_context};
    use crate::world::{BlockInteraction, Explosion};
    use pumpkin_data::{BlockState, data_component_impl::ContainerLootImpl, dimension::Dimension};
    use pumpkin_util::{GameMode, PermissionLvl};
    use pumpkin_world::{
        chunk::ChunkData,
        world::{BlockAccessor, BlockFlags},
    };

    #[test]
    fn lid_open_bounding_box_matches_vanilla() {
        let position = BlockPos::new(0, 64, 0);
        let cases = [
            (BlockDirection::Up, [0.0, 65.0, 0.0], [1.0, 65.5, 1.0]),
            (BlockDirection::Down, [0.0, 63.5, 0.0], [1.0, 64.0, 1.0]),
            (BlockDirection::North, [0.0, 64.0, -0.5], [1.0, 65.0, 0.0]),
            (BlockDirection::South, [0.0, 64.0, 1.0], [1.0, 65.0, 1.5]),
            (BlockDirection::West, [-0.5, 64.0, 0.0], [0.0, 65.0, 1.0]),
            (BlockDirection::East, [1.0, 64.0, 0.0], [1.5, 65.0, 1.0]),
        ];

        for (facing, min, max) in cases {
            let bounds = ShulkerBoxBlock::lid_open_bounding_box(&position, facing);
            let inset = ShulkerBoxBlock::LID_OPEN_INSET;
            let close = |a: f64, b: f64| (a - b).abs() < 1.0e-9;
            assert!(close(bounds.min.x, min[0] + inset));
            assert!(close(bounds.min.y, min[1] + inset));
            assert!(close(bounds.min.z, min[2] + inset));
            assert!(close(bounds.max.x, max[0] - inset));
            assert!(close(bounds.max.y, max[1] - inset));
            assert!(close(bounds.max.z, max[2] - inset));
        }
    }

    struct OpenBox(BlockDirection);

    impl BlockAccessor for OpenBox {
        fn get_block(&self, _: &BlockPos) -> &'static Block {
            &Block::SHULKER_BOX
        }

        fn get_block_state(&self, _: &BlockPos) -> &'static BlockState {
            Block::SHULKER_BOX.default_state
        }

        fn get_block_state_id(&self, _: &BlockPos) -> BlockStateId {
            Block::SHULKER_BOX.default_state.id
        }

        fn get_block_and_state(&self, _: &BlockPos) -> (&'static Block, &'static BlockState) {
            (&Block::SHULKER_BOX, Block::SHULKER_BOX.default_state)
        }

        fn open_shulker_box_lid(&self, _: &BlockPos) -> Option<(BlockDirection, BoundingBox)> {
            Some((self.0, BoundingBox::new_array([0.0; 3], [1.0; 3])))
        }
    }

    #[test]
    fn mobs_stand_on_an_open_box_unless_it_opens_sideways() {
        for (lid, stands, sturdy) in [
            (BlockDirection::Up, true, false),
            (BlockDirection::Down, true, true),
            (BlockDirection::North, false, false),
        ] {
            assert_eq!(entity_can_stand_on(&OpenBox(lid), &POS), stands);
            assert_eq!(snow::can_place_at(&OpenBox(lid), &POS), stands);
            assert!(!is_collision_shape_full_block(&OpenBox(lid), &POS));
            assert_eq!(
                is_face_sturdy(&OpenBox(lid), &POS, BlockDirection::Up),
                sturdy
            );
        }
    }

    const POS: BlockPos = BlockPos::new(8, 64, 8);

    struct ReplaceBox(Arc<Player>);

    impl EventRwHandler<LootGenerateEvent> for ReplaceBox {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = self.0.world();
                self.0.gamemode.store(GameMode::Creative);
                world.break_block(&POS, Some(&self.0), BlockFlags::NOTIFY_ALL);
                world.set_block_state(
                    &POS,
                    Block::SHULKER_BOX.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            })
        }
    }

    fn pack_box(world: &World) -> Option<()> {
        let mut packed = ItemStack::new(1, &Item::SHULKER_BOX);
        packed.set_data_component(ContainerLootImpl {
            loot_table: "minecraft:chests/simple_dungeon".to_string(),
            seed: 7,
        });
        world.get_block_entity(&POS)?.apply_item_components(&packed);
        Some(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_box_replaced_during_its_loot_event_drops_once_with_the_loot_table()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(POS.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &POS,
            Block::SHULKER_BOX.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Breaker")?;
        player.permission_lvl.store(PermissionLvl::Four);
        server.plugin_manager.register_blocking(
            Arc::new(ReplaceBox(player.clone())),
            EventPriority::Normal,
            None,
        );
        let packed_drops = || {
            world
                .get_nearby_entities(POS.to_centered_f64(), 2.0)
                .values()
                .filter_map(|entity| entity.get_item_entity())
                .map(|item| {
                    let stack = item.get_item_stack().lock().unwrap();
                    stack.get_data_component::<ContainerLootImpl>().is_some()
                })
                .collect::<Vec<_>>()
        };

        let table = Arc::new(
            parse_loot_table(
                r#"{"pools":[{"entries":[{"type":"minecraft:dynamic","name":"minecraft:contents"}]}]}"#,
            )
            .ok_or("invalid table")?,
        );
        server
            .datapack_manager
            .insert_loot_table("minecraft:blocks/shulker_box".to_string(), table.clone());
        let flags = BlockFlags::NOTIFY_ALL;
        let explosion = Explosion::new(2.0, POS.to_centered_f64(), BlockInteraction::Destroy);
        let breaks: [&dyn Fn(); 5] = [
            &|| assert_eq!(world.break_block(&POS, Some(&player), flags), None),
            &|| {
                player.gamemode.store(GameMode::Survival);
                assert_eq!(
                    world.mine_block(&POS, &player, flags, ItemStack::EMPTY),
                    None
                );
            },
            &|| assert_eq!(world.break_block(&POS, None, flags), None),
            &|| assert!(!world.break_block_naturally(&POS, None, false, flags)),
            &|| {
                explosion.explode(&world);
            },
        ];
        player.gamemode.store(GameMode::Creative);
        for (index, break_box) in breaks.iter().enumerate() {
            pack_box(&world).ok_or("missing box")?;
            break_box();
            assert_eq!(packed_drops(), vec![true; index + 1]);
            assert_eq!(world.get_block(&POS), &Block::SHULKER_BOX);
        }

        pack_box(&world).ok_or("missing replacement")?;
        let params = LootContextParameters {
            world: Some(&world),
            position: Some(POS.to_centered_f64()),
            ..Default::default()
        };
        assert!(generate_dynamic_loot_with_context(&table, 0, &params).is_empty());
        assert_eq!(packed_drops(), [true; 6]);

        pack_box(&world).ok_or("missing replacement")?;
        assert!(HopperBlockEntity::get_container_at(&world, &POS).is_none());
        assert_eq!(packed_drops(), [true; 7]);

        pack_box(&world).ok_or("missing replacement")?;
        let screen = ShulkerBoxScreenFactory {
            world: world.clone(),
            entity: world.get_block_entity(&POS).ok_or("missing replacement")?,
        };
        assert!(
            screen
                .create_screen_handler(1, &player.inventory, player.as_ref())
                .is_none()
        );
        assert_eq!(packed_drops(), [true; 8]);
        Ok(())
    }
}
