use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId, block_properties::SnowLikeProperties,
    data_component_impl::CanPlaceOnImpl, dimension::Dimension, item::Item, item_stack::ItemStack,
    packet::CURRENT_MC_VERSION, statistic::StatisticCategory,
};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{
    Packet,
    bedrock::{
        client::{
            inventory_content::CInventoryContent, inventory_slot::CInventorySlot,
            item_stack_response::CItemStackResponse, update_block::CUpdateBlock,
        },
        network_item::{
            ContainerName, FullContainerName, NetworkItemDescriptor, NetworkItemStackDescriptor,
        },
        server::inventory_transaction::{
            HandSlot, InventoryAction, LegacySetItemSlot, SInventoryTransaction, TransactionData,
            UseItemTransactionData, WINDOW_ID_INVENTORY, WINDOW_ID_OFF_HAND,
        },
    },
    codec::item_stack_seralizer::ItemStackSerializer,
    codec::var_int::VarInt,
    codec::var_uint::VarUInt,
    java::{
        client::play::{CAcknowledgeBlockChange, CBlockUpdate, CKeepAlive, CSetPlayerInventory},
        packet_decoder::TCPNetworkDecoder,
        server::play::SUseItemOn,
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
    serial::PacketRead,
};
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    permission::PermissionLvl,
};
use pumpkin_world::chunk::ChunkData;

use crate::{
    block::{BlockBehaviour, BlockMetadata, CanUpdateAtArgs, registry::BlockRegistry},
    entity::{EntityBase, ai::test_support, player::Player},
    net::{
        ClientPlatform, GameProfile, PlayerConfig,
        bedrock::{BedrockClient, OutgoingPacket, split_raw_packet},
    },
    plugin::{
        BoxFuture, EventPriority, EventRwHandler, api::events::block::block_place::BlockPlaceEvent,
    },
    server::Server,
};

use super::{BlockFlags, World};
use crate::block::{
    BlockPlaceContext,
    placement::{PlacementSource, PlacementStates},
};
use crate::plugin::api::events::player::player_advancement_done::PlayerAdvancementDoneEvent;
use crate::plugin::api::events::player::player_interact_event::PlayerInteractEvent;
use crate::plugin::api::events::player::player_item_consume::PlayerItemConsumeEvent;
use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
use crate::plugin::api::events::world::generic_game::GenericGameEvent;

use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
use crate::plugin::api::events::inventory::inventory_move_item::InventoryMoveItemEvent;
use crate::plugin::api::events::world::loot_generate::LootGenerateEvent;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const SUPPORT: BlockPos = BlockPos::new(8, 63, 8);
const TARGET: BlockPos = BlockPos::new(8, 64, 8);

fn placement_world(server: &Server) -> Arc<World> {
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    world
}

fn prepare_player(player: &Player) {
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 7.5));
    // Keep spawn protection from rejecting the fixture before the tested callback.
    player.permission_lvl.store(PermissionLvl::Four);
    player.set_client_loaded(true);
    player
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            SUPPORT.chunk_position(),
            std::num::NonZero::new(2).unwrap(),
        ));
    player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(SUPPORT.chunk_position());
}

fn use_item_on(position: BlockPos, hand: Hand) -> SUseItemOn {
    SUseItemOn {
        hand: i32::from(hand.packet_id()).into(),
        position,
        face: 1.into(),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: 17.into(),
    }
}

struct UpdateSnowDuringSelection {
    original: BlockStateId,
    updated: BlockStateId,
}

impl BlockMetadata for UpdateSnowDuringSelection {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::SNOW.id])
    }
}

impl BlockBehaviour for UpdateSnowDuringSelection {
    fn can_update_at(&self, args: CanUpdateAtArgs<'_>) -> bool {
        assert_eq!(args.state_id, self.original);
        // Change the same block after its state has been read by target selection.
        args.player
            .world()
            .set_block_state(args.position, self.updated, BlockFlags::empty());
        true
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn placement_preserves_a_newer_state_of_the_same_block_and_its_source() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SnowPlacement")?;
    prepare_player(&player);

    let original = Block::SNOW.default_state.id;
    let mut snow = SnowLikeProperties::from_state_id(original);
    snow.layers = 2;
    let updated = snow.to_state_id(&Block::SNOW);
    assert_ne!(original, updated);
    let mut registry = BlockRegistry::default();
    registry.register(UpdateSnowDuringSelection { original, updated });

    let inventory = player.inventory();
    for clicked in [TARGET, SUPPORT] {
        world.set_block_state(&TARGET, original, BlockFlags::empty());
        assert_eq!(world.get_block_state_id(&TARGET), original);
        let source = ItemStack::new(2, &Item::SNOW);
        inventory.set_slot(0, source.clone());
        let hand = PlacementSource::capture(&player, Hand::Right);
        let placement = registry.place_block_from(
            &player,
            &Block::SNOW,
            &server,
            &BlockPlaceContext {
                clicked_pos: clicked,
                clicked_face: BlockDirection::Up,
                cursor_pos: Vector3::new(0.5, 1.0, 0.5),
            },
            &source,
            Some((
                &hand,
                PlacementStates::capture(
                    &world,
                    clicked,
                    BlockDirection::Up,
                    world.get_block_state_id(&clicked),
                    Some(&Block::SNOW),
                ),
            )),
        );

        assert!(matches!(placement, Ok(None)), "{clicked:?}: {placement:?}");
        assert_eq!(world.get_block_state_id(&TARGET), updated);
        let current = inventory.get_slot(0);
        assert_eq!(current.uid, source.uid);
        assert_eq!(current.item_count, 2);
    }
    world.set_block_state(&TARGET, original, BlockFlags::NOTIFY_ALL);
    let result = registry.place_block(
        &player,
        &Block::SNOW,
        &server,
        &BlockPlaceContext {
            clicked_pos: SUPPORT,
            clicked_face: BlockDirection::Up,
            cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        },
        &inventory.held_item(),
    );
    assert!(matches!(result, Ok(None)));
    assert_eq!(world.get_block_state_id(&TARGET), updated);
    assert_eq!(
        world
            .unsent_block_changes
            .lock()
            .unwrap()
            .get(&TARGET)
            .map(|change| change.state),
        Some(updated)
    );
    server.shutdown().await;
    Ok(())
}

struct ChangePlacementMode(GameMode);

impl EventRwHandler<BlockPlaceEvent> for ChangePlacementMode {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPlaceEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { event.player.gamemode.store(self.0) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_placement_rechecks_mode_and_adventure_permission_after_callback() -> TestResult {
    for (mode, stack_can_place, expected_placed) in [
        (GameMode::Spectator, true, false),
        (GameMode::Adventure, false, false),
        (GameMode::Adventure, true, true),
    ] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = placement_world(&server);
        let (player, _peer) =
            test_support::java_sound_recipient(&server, &world, "PlacementPermission")?;
        prepare_player(&player);
        assert_eq!(player.gamemode.load(), GameMode::Survival);
        assert_eq!(world.get_block(&TARGET), &Block::AIR);

        let mut source = ItemStack::new(2, &Item::DIRT);
        if stack_can_place {
            let mut predicate = NbtCompound::new();
            predicate.put_string("blocks", "minecraft:stone".to_owned());
            source.set_data_component(CanPlaceOnImpl {
                predicate: NbtTag::Compound(predicate),
            });
        }
        player.inventory().set_held_item(source);
        server.plugin_manager.register_blocking(
            Arc::new(ChangePlacementMode(mode)),
            EventPriority::Normal,
            None,
        );

        let placement = server.block_registry.place_block(
            &player,
            &Block::DIRT,
            &server,
            &BlockPlaceContext {
                clicked_pos: SUPPORT,
                clicked_face: BlockDirection::Up,
                cursor_pos: Vector3::new(0.5, 1.0, 0.5),
            },
            &player.inventory().held_item(),
        );

        assert_eq!(player.gamemode.load(), mode);
        assert!(
            if expected_placed {
                matches!(placement, Ok(Some(_)))
            } else {
                matches!(placement, Ok(None))
            },
            "{mode:?}, stack_can_place={stack_can_place}: {placement:?}"
        );
        let expected = if expected_placed {
            &Block::DIRT
        } else {
            &Block::AIR
        };
        assert_eq!(world.get_block(&TARGET), expected);
        server.shutdown().await;
    }
    Ok(())
}

struct SwapStackOnce(AtomicBool, Hand);

impl EventRwHandler<BlockPlaceEvent> for SwapStackOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPlaceEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                event
                    .player
                    .inventory()
                    .set_stack_in_hand(self.1, ItemStack::new(2, &Item::DIRT));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_stack_survives_placement_and_can_be_used_next() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SwapBuilder")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("Missing Java client")?;
    let original = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_held_item(original.clone());
    server.plugin_manager.register_blocking(
        Arc::new(SwapStackOnce(AtomicBool::new(true), Hand::Right)),
        EventPriority::Normal,
        None,
    );
    let packet = use_item_on(SUPPORT, Hand::Right);
    java.handle_use_item_on(&player, &packet, &server)?;
    let replacement = player.inventory().held_item();
    assert_ne!(replacement.uid, original.uid);
    assert!(replacement.are_equal(&original));
    assert_eq!(world.get_block(&TARGET), &Block::AIR);

    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    let remainder = player.inventory().held_item();
    assert_eq!(remainder.uid, replacement.uid);
    assert_eq!(remainder.item_count, 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simulated_placement_rechecks_the_hand_before_writing() -> TestResult {
    use crate::entity::player::simulated_player::SimulatedPlayer;
    for hand in [Hand::Right, Hand::Left] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = placement_world(&server);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SimBuilder")?;
        prepare_player(&player);
        let original = ItemStack::new(2, &Item::DIRT);
        player.inventory().set_stack_in_hand(hand, original.clone());
        let builder = SimulatedPlayer::new(player, Arc::downgrade(&server));
        server.plugin_manager.register_blocking(
            Arc::new(SwapStackOnce(AtomicBool::new(true), hand)),
            EventPriority::Normal,
            None,
        );
        let place = || builder.use_block_face(&SUPPORT, BlockDirection::Up, hand);
        let first = place();
        let replacement = builder.held_item(hand);
        assert_ne!(replacement.uid, original.uid);
        assert!(replacement.are_equal(&original));
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
        assert!(first.is_err());
        place()?;
        assert_eq!(world.get_block(&TARGET), &Block::DIRT);
        let remainder = builder.held_item(hand);
        assert_eq!(remainder.uid, replacement.uid);
        assert_eq!(remainder.item_count, 1);
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn overlapping_flushes_deliver_the_placement_correction_last() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, _observer, mut packets) = bedrock_builder(&server, &world).await?;
    let air = Block::AIR.default_state.id;
    let snow = Block::SNOW.default_state.id;
    let epoch = world.block_update_epoch();
    world.register_block_change(TARGET, snow);
    let mut sent = Vec::new();
    world.flush_block_updates_with(|changes| {
        if sent.is_empty() {
            world.refresh_pending_block_update(TARGET, Some(air), epoch);
            world.flush_block_updates();
        }
        sent.extend_from_slice(changes);
        world.send_block_changes(&world.players.load(), changes);
    });
    assert_eq!(sent, [(TARGET, snow), (TARGET, air)]);
    assert_eq!(
        last_bedrock_update(&mut packets, TARGET)?,
        Some(BlockState::to_be_network_id(air))
    );
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn placement_refresh_rechecks_the_cell_when_a_flush_drains_its_pending_update() -> TestResult
{
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, _observer, mut packets) = bedrock_builder(&server, &world).await?;
    let air = Block::AIR.default_state.id;
    let snow = Block::SNOW.default_state.id;
    world.register_block_change(TARGET, snow);
    let mut reads = 0;
    world.refresh_pending_block_update_with(TARGET, Some(air), world.block_update_epoch(), || {
        let current = world.get_block_state_id_if_loaded(&TARGET);
        reads += 1;
        if reads == 1 {
            world.flush_block_updates();
            world.set_block_state(
                &TARGET,
                Block::GOLD_BLOCK.default_state.id,
                BlockFlags::empty(),
            );
        }
        current
    });
    assert_eq!(reads, 2);
    assert_eq!(
        last_bedrock_update(&mut packets, TARGET)?,
        Some(BlockState::to_be_network_id(snow))
    );
    world.flush_block_updates();
    assert_eq!(
        last_bedrock_update(&mut packets, TARGET)?,
        Some(BlockState::to_be_network_id(
            Block::GOLD_BLOCK.default_state.id
        ))
    );
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn placement_refresh_preserves_equal_value_rewrites() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, _observer, mut packets) = bedrock_builder(&server, &world).await?;
    let air = BlockStateId::AIR;
    let snow = Block::SNOW.default_state.id;
    for batch in [false, true] {
        world.set_block_state(&TARGET, air, BlockFlags::empty());
        world.register_block_change(TARGET, snow);
        let mut reads = 0;
        world.refresh_pending_block_update_with(
            TARGET,
            Some(air),
            world.block_update_epoch(),
            || {
                let current = world.get_block_state_id_if_loaded(&TARGET);
                reads += 1;
                if reads == 1 {
                    assert_eq!(current, Some(air));
                    world.set_block_state(&TARGET, snow, BlockFlags::empty());
                    if batch {
                        world.queue_block_updates(&[(TARGET, snow)]);
                    } else {
                        world.register_block_change(TARGET, snow);
                    }
                }
                current
            },
        );
        assert!(reads > 0);
        world.flush_block_updates();
        assert_eq!(
            last_bedrock_update(&mut packets, TARGET)?,
            Some(BlockState::to_be_network_id(snow))
        );
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct ReplaceComposterOnTransfer(AtomicBool);

impl EventRwHandler<InventoryMoveItemEvent> for ReplaceComposterOnTransfer {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut InventoryMoveItemEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                assert_eq!(event.target_pos, SUPPORT);
                event.world.set_block_state(
                    &SUPPORT,
                    Block::STONE.default_state.id,
                    BlockFlags::empty(),
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hopper_restores_rejected_composter_input_and_retries() -> TestResult {
    use crate::block::entities::{BlockEntity, hopper::HopperBlockEntity};
    use pumpkin_data::block_properties::ComposterLikeProperties;
    use pumpkin_inventory::Inventory;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let empty = Block::COMPOSTER.default_state.id;
    world.set_block_state(&SUPPORT, empty, BlockFlags::empty());
    world.set_block_state(&TARGET, Block::HOPPER.default_state.id, BlockFlags::empty());
    let hopper = Arc::new(HopperBlockEntity::new(TARGET));
    world.add_block_entity(hopper.clone());
    let source = ItemStack::new(2, &Item::HAY_BLOCK);
    hopper.set_stack(0, source.clone());
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceComposterOnTransfer(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    hopper.tick(&world);
    assert_eq!(world.get_block(&SUPPORT), &Block::STONE);
    assert!(hopper.get_stack(0).are_equal(&source));
    world.set_block_state(&SUPPORT, empty, BlockFlags::empty());
    hopper.tick(&world);
    assert_eq!(
        ComposterLikeProperties::from_state_id(world.get_block_state_id(&SUPPORT)).level,
        1
    );
    assert_eq!(hopper.get_stack(0).item_count, 1);
    server.shutdown().await;
    Ok(())
}

struct EmptyComposterOnPull(AtomicBool);

impl EventRwHandler<InventoryMoveItemEvent> for EmptyComposterOnPull {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut InventoryMoveItemEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                assert_eq!((event.source_pos, event.target_pos), (TARGET, SUPPORT));
                assert_eq!(event.item_id, Item::BONE_MEAL.registry_key);
                event.world.set_block_state(
                    &TARGET,
                    Block::COMPOSTER.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        })
    }
}

fn ready_composter() -> BlockStateId {
    let mut props = pumpkin_data::block_properties::ComposterLikeProperties::from_state_id(
        Block::COMPOSTER.default_state.id,
    );
    props.level = 8;
    props.to_state_id(&Block::COMPOSTER)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hopper_rejects_stale_composter_output_and_retries() -> TestResult {
    use crate::block::entities::{BlockEntity, hopper::HopperBlockEntity};
    use pumpkin_inventory::Inventory;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::HOPPER.default_state.id,
        BlockFlags::empty(),
    );
    let hopper = Arc::new(HopperBlockEntity::new(SUPPORT));
    world.add_block_entity(hopper.clone());
    world.set_block_state(&TARGET, ready_composter(), BlockFlags::empty());
    let listener = Arc::new(EmptyComposterOnPull(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    hopper.tick(&world);
    assert!(!listener.0.load(Ordering::Relaxed));
    assert_eq!(
        world.get_block_state_id(&TARGET),
        Block::COMPOSTER.default_state.id
    );
    assert!(hopper.is_empty());

    world.set_block_state(&TARGET, ready_composter(), BlockFlags::empty());
    hopper.tick(&world);
    assert_eq!(
        world.get_block_state_id(&TARGET),
        Block::COMPOSTER.default_state.id
    );
    let received = hopper.get_stack(0);
    assert_eq!((received.item, received.item_count), (&Item::BONE_MEAL, 1));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn stale_composter_output_preserves_the_stack_and_replacement() -> TestResult {
    use crate::block::entities::hopper::HopperBlockEntity;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(&TARGET, ready_composter(), BlockFlags::empty());
    let source = HopperBlockEntity::get_container_at(&world, &TARGET).ok_or("missing output")?;
    let approved = source.get_stack(0);
    assert_eq!(approved.item, &Item::BONE_MEAL);
    world.set_block_state(&TARGET, Block::STONE.default_state.id, BlockFlags::empty());
    assert!(HopperBlockEntity::take_one(source.as_ref(), 0, &approved).is_none());
    assert!(source.remove_stack(0).is_empty());
    assert!(source.remove_stack_specific(0, 1).is_empty());
    assert!(source.get_stack(0).are_equal(&approved));
    assert_eq!(world.get_block(&TARGET), &Block::STONE);

    world.set_block_state(&TARGET, ready_composter(), BlockFlags::empty());
    let fresh = HopperBlockEntity::get_container_at(&world, &TARGET).ok_or("missing output")?;
    let taken = HopperBlockEntity::take_one(fresh.as_ref(), 0, &approved).ok_or("failed take")?;
    assert_eq!(
        world.get_block_state_id(&TARGET),
        Block::COMPOSTER.default_state.id
    );
    // A failed offer must not reset a newly refilled composter or reopen the old output.
    world.set_block_state(&TARGET, ready_composter(), BlockFlags::empty());
    assert!(HopperBlockEntity::put_back(fresh.as_ref(), 0, taken).is_none());
    assert!(fresh.get_stack(0).are_equal(&approved));
    assert!(HopperBlockEntity::take_one(fresh.as_ref(), 0, &approved).is_none());
    assert_eq!(world.get_block_state_id(&TARGET), ready_composter());
    server.shutdown().await;
    Ok(())
}

struct CancelAfterSnow(AtomicBool);

impl EventRwHandler<BlockPlaceEvent> for CancelAfterSnow {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPlaceEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                let world = event.player.world();
                world.set_block_state(
                    &TARGET,
                    Block::SNOW.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
                world.flush_block_updates();
                world.set_block_state(&TARGET, Block::AIR.default_state.id, BlockFlags::empty());
                event.cancelled = true;
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_placement_repairs_an_intermediate_state_already_sent_to_observers() -> TestResult
{
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "CancelSnow")?;
    prepare_player(&player);
    let (client, observer, mut packets) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    server.plugin_manager.register_blocking(
        Arc::new(CancelAfterSnow(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_held_item(source.clone());
    let java = player.client.java().ok_or("missing Java client")?;
    for (block, count) in [(&Block::AIR, 2), (&Block::DIRT, 1)] {
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        if count == 2 {
            assert_eq!(
                last_bedrock_update(&mut packets, TARGET)?,
                Some(BlockState::to_be_network_id(Block::SNOW.default_state.id))
            );
        }
        world.flush_block_updates();
        assert_eq!(
            last_bedrock_update(&mut packets, TARGET)?,
            Some(BlockState::to_be_network_id(block.default_state.id))
        );
        assert_eq!(world.get_block(&TARGET), block);
        let held = player.inventory().held_item();
        assert_eq!(held.uid, source.uid);
        assert_eq!(held.item_count, count);
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct ReplaceUpperCellOnce(AtomicBool);

impl EventRwHandler<PlayerInteractEvent> for ReplaceUpperCellOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                let world = event.player.world();
                world.set_block_state(
                    &TARGET.up(),
                    Block::SNOW.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
                world.set_block_state(
                    &TARGET.up(),
                    Block::STONE.default_state.id,
                    BlockFlags::empty(),
                );
            }
        })
    }
}

struct ReplaceUpperAfterStat;

impl EventRwHandler<PlayerStatisticIncrementEvent> for ReplaceUpperAfterStat {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.statistic_id == format!("Used:{}", Item::OAK_DOOR.id) {
                let world = event.player.world();
                assert_eq!(world.get_block(&TARGET.up()), &Block::OAK_DOOR);
                world.flush_block_updates();
                world.set_block_state(
                    &TARGET.up(),
                    Block::GOLD_BLOCK.default_state.id,
                    BlockFlags::empty(),
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn door_observer_receives_upper_cell_after_rejection_and_retry() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "UpperBuilder")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("Missing Java client")?;
    let (client, observer, mut packets) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    let source = ItemStack::new(2, &Item::OAK_DOOR);
    player.inventory().set_held_item(source.clone());
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceUpperCellOnce(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceUpperAfterStat),
        EventPriority::Normal,
        None,
    );
    for (upper, uses) in [(&Block::STONE, 0), (&Block::GOLD_BLOCK, 1)] {
        if uses == 1 {
            world.set_block_state(
                &TARGET.up(),
                Block::AIR.default_state.id,
                BlockFlags::empty(),
            );
        }
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        player.process_inbound_packets();
        if uses == 0 {
            assert_eq!(world.get_block(&TARGET), &Block::AIR);
        }
        assert_eq!(world.get_block(&TARGET.up()), upper);
        assert_eq!(player.inventory().held_item().uid, source.uid);
        assert_eq!(
            i32::from(player.inventory().held_item().item_count),
            2 - uses
        );
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_DOOR.id)),
            uses
        );
        world.flush_block_updates();
        assert_eq!(
            last_bedrock_update(&mut packets, TARGET.up())?,
            Some(BlockState::to_be_network_id(upper.default_state.id))
        );
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct FloodUpperCellOnce(AtomicBool);

impl EventRwHandler<PlayerInteractEvent> for FloodUpperCellOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                event.player.world().set_block_state(
                    &TARGET.up(),
                    Block::WATER.default_state.id,
                    BlockFlags::empty(),
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn door_preserves_water_added_above_the_target_before_placement() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "DoorBuilder")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("Missing Java client")?;
    let source = ItemStack::new(2, &Item::OAK_DOOR);
    player.inventory().set_held_item(source.clone());
    server.plugin_manager.register_blocking(
        Arc::new(FloodUpperCellOnce(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    let click = use_item_on(SUPPORT, Hand::Right);
    java.handle_use_item_on(&player, &click, &server)?;
    player.process_inbound_packets();
    assert_eq!(world.get_block(&TARGET.up()), &Block::WATER);
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert_eq!(player.inventory().held_item().uid, source.uid);
    assert!(player.inventory().held_item().are_equal(&source));
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_DOOR.id)),
        0
    );
    java.handle_use_item_on(&player, &click, &server)?;
    player.process_inbound_packets();
    assert_eq!(world.get_block(&TARGET), &Block::OAK_DOOR);
    assert_eq!(world.get_block(&TARGET.up()), &Block::OAK_DOOR);
    assert_eq!(player.inventory().held_item().uid, source.uid);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::OAK_DOOR.id)),
        1
    );
    server.shutdown().await;
    Ok(())
}

struct OccupyCompanion(BlockPos, AtomicBool);

impl EventRwHandler<BlockPlaceEvent> for OccupyCompanion {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPlaceEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.1.swap(false, Ordering::Relaxed) {
                event.player.world().set_block_state(
                    &self.0,
                    Block::STONE.default_state.id,
                    BlockFlags::empty(),
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn door_and_cross_chunk_bed_preserve_an_occupied_companion_and_retry() -> TestResult {
    for (item, block, first, second) in [
        (&Item::OAK_DOOR, &Block::OAK_DOOR, SUPPORT, TARGET),
        (
            &Item::RED_BED,
            &Block::RED_BED,
            BlockPos::new(8, 63, 15),
            BlockPos::new(8, 63, 16),
        ),
    ] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = placement_world(&server);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 1), ChunkData::empty_sync(0, 1));
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "PairBuilder")?;
        prepare_player(&player);
        player
            .get_entity()
            .set_pos(Vector3::new(8.5, 64.0, f64::from(first.0.z) - 0.5));
        let java = player.client.java().ok_or("Missing Java client")?;
        world.set_block_state(
            &first.down(),
            Block::STONE.default_state.id,
            BlockFlags::empty(),
        );
        if second != first.up() {
            world.set_block_state(
                &second.down(),
                Block::STONE.default_state.id,
                BlockFlags::empty(),
            );
        }
        world.set_block_state(&first, Block::SNOW.default_state.id, BlockFlags::empty());
        let source = ItemStack::new(1, item);
        player.inventory().set_slot(0, source.clone());
        server.plugin_manager.register_blocking(
            Arc::new(OccupyCompanion(second, AtomicBool::new(true))),
            EventPriority::Normal,
            None,
        );
        let click = use_item_on(first, Hand::Right);
        java.handle_use_item_on(&player, &click, &server)?;
        player.process_inbound_packets();
        assert_eq!(world.get_block(&first), &Block::SNOW);
        assert_eq!(world.get_block(&second), &Block::STONE);
        assert_eq!(player.inventory().held_item().uid, source.uid);
        assert_eq!(player.inventory().held_item().item_count, 1);
        world.set_block_state(&second, Block::AIR.default_state.id, BlockFlags::empty());
        java.handle_use_item_on(&player, &click, &server)?;
        player.process_inbound_packets();
        for pos in [first, second] {
            assert_eq!(world.get_block(&pos), block);
            assert_eq!(
                world.get_block_entity(&pos).is_some(),
                block == &Block::RED_BED
            );
        }
        assert!(player.inventory().held_item().is_empty());
        server.shutdown().await;
    }
    Ok(())
}

struct ReplacePlacementTarget(AtomicBool);

impl EventRwHandler<BlockPlaceEvent> for ReplacePlacementTarget {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPlaceEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.load(Ordering::Relaxed) {
                let inventory = event.player.inventory();
                let source = if inventory.held_item().is_empty() {
                    inventory.off_hand_item()
                } else {
                    inventory.held_item()
                };
                assert_eq!((source.item, source.item_count), (&Item::DIRT, 2));
                event.player.world().set_block_state(
                    &TARGET,
                    Block::GOLD_BLOCK.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
                event.player.world().set_block_state(
                    &TARGET,
                    Block::COBBLESTONE.default_state.id,
                    BlockFlags::empty(),
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_of_reach_placement_corrects_the_slot_without_reading_the_target() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "DistantBuilder")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("Missing Java client")?;
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_held_item(source.clone());
    let distant = BlockPos::new(128, 63, 8);
    assert!(world.get_block_state_id_if_loaded(&distant).is_none());
    let result = java.handle_use_item_on(&player, &use_item_on(distant, Hand::Right), &server);
    assert!(matches!(
        result,
        Err(crate::net::java::play::BlockPlacingError::BlockOutOfReach)
    ));
    assert!(world.get_block_state_id_if_loaded(&distant).is_none());
    let current = player.inventory().held_item();
    assert_eq!(current.uid, source.uid);
    assert!(current.are_equal(&source));
    player.process_inbound_packets();
    java.try_send_packet(&CKeepAlive::new(73));
    assert_java_slot_correction(peer, 0, None).await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_java_placement_sends_the_authoritative_source_slot() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    server.plugin_manager.register_blocking(
        Arc::new(ReplacePlacementTarget(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );

    for (hand, name, physical_slot) in [
        (Hand::Right, "MainhandBuilder", 4),
        (Hand::Left, "OffhandBuilder", PlayerInventory::OFF_HAND_SLOT),
    ] {
        let (player, peer) = test_support::java_sound_recipient(&server, &world, name)?;
        prepare_player(&player);
        let java = player.client.java().ok_or("Missing Java client")?;
        let inventory = player.inventory();
        let source = ItemStack::new(2, &Item::DIRT);
        inventory.set_selected_slot(4);
        inventory.set_slot(physical_slot, source.clone());
        world.set_block_state(&TARGET, Block::AIR.default_state.id, BlockFlags::empty());
        assert_eq!(world.get_block(&TARGET), &Block::AIR);

        java.handle_use_item_on(&player, &use_item_on(SUPPORT, hand), &server)?;
        player.process_inbound_packets();
        java.try_send_packet(&CKeepAlive::new(73));

        assert_eq!(world.get_block(&TARGET), &Block::COBBLESTONE);
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::DIRT.id)),
            0
        );
        let current = inventory.get_slot(physical_slot);
        assert_eq!(current.uid, source.uid);
        assert_eq!(current.item_count, 2);
        assert_java_slot_correction(
            peer,
            physical_slot,
            Some(Block::COBBLESTONE.default_state.id),
        )
        .await?;
    }
    server.shutdown().await;
    Ok(())
}

struct ReplaceAfterPlacement;

impl BlockMetadata for ReplaceAfterPlacement {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::DIRT.id, Block::BARREL.id])
    }
}

impl BlockBehaviour for ReplaceAfterPlacement {
    fn placed(&self, args: crate::block::PlacedArgs<'_>) {
        if args.block == &Block::BARREL {
            args.world.set_block_state(
                args.position,
                Block::DECORATED_POT.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            let pot = args
                .world
                .get_block_entity(args.position)
                .and_then(crate::block::entities::BlockEntity::get_inventory)
                .expect("replacement pot");
            pot.set_stack(0, ItemStack::new(1, &Item::ARROW));
        }
    }

    fn player_placed(&self, args: crate::block::PlayerPlacedArgs<'_>) {
        args.world.set_block_state(
            args.position,
            Block::COBBLESTONE.default_state.id,
            BlockFlags::empty(),
        );
    }
}

#[tokio::test]
async fn placement_does_not_apply_barrel_components_to_a_replacement_pot() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY.set(Some(|registry| {
        registry.register_override(ReplaceAfterPlacement);
    }));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "BarrelBuilder")?;
    prepare_player(&player);
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::BARREL));
    let java = player.client.java().ok_or("missing Java client")?;
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::DECORATED_POT);
    let stored = world
        .get_live_block_entity(&TARGET)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing replacement pot")?
        .get_stack(0);
    assert_eq!((stored.item, stored.item_count), (&Item::ARROW, 1));
    assert_eq!(player.inventory().held_item().item_count, 1);
    server.shutdown().await;
    Ok(())
}

fn last_bedrock_updates<const N: usize>(
    packets: &mut tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    positions: [BlockPos; N],
) -> Result<[Option<u32>; N], Box<dyn std::error::Error>> {
    let mut last = [None; N];
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = split_raw_packet(&packet.data) else {
            continue;
        };
        let mut wire = payload.as_ref();
        if i32::from(id) == CUpdateBlock::PACKET_ID {
            let cell = BlockPos::read(&mut wire)?;
            let runtime_id = VarUInt::read(&mut wire)?.0;
            let _flags = VarUInt::read(&mut wire)?;
            let layer = VarUInt::read(&mut wire)?.0;
            if layer == 0
                && let Some(index) = positions.iter().position(|pos| *pos == cell)
            {
                last[index] = Some(runtime_id);
            }
        }
    }
    Ok(last)
}

fn last_bedrock_update(
    packets: &mut tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    position: BlockPos,
) -> Result<Option<u32>, Box<dyn std::error::Error>> {
    Ok(last_bedrock_updates(packets, [position])?[0])
}

struct ReplaceAfterPlacementStat;

impl EventRwHandler<PlayerStatisticIncrementEvent> for ReplaceAfterPlacementStat {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.player.world().flush_block_updates();
            if event.statistic_id == format!("Used:{}", Item::HAY_BLOCK.id)
                || event.statistic_id == format!("Used:{}", Item::ARROW.id)
            {
                event.player.world().set_block_state(
                    &SUPPORT,
                    Block::GOLD_BLOCK.default_state.id,
                    BlockFlags::empty(),
                );
            } else if event.statistic_id == format!("Used:{}", Item::BRICKS.id) {
                event.player.world().set_block_state(
                    &TARGET.up(),
                    Block::GOLD_BLOCK.default_state.id,
                    BlockFlags::empty(),
                );
            } else if event.statistic_id == format!("Used:{}", Item::DIRT.id) {
                let world = event.player.world();
                assert_eq!(world.get_block(&TARGET), &Block::COBBLESTONE);
                world.set_block_state(
                    &SUPPORT,
                    Block::IRON_BLOCK.default_state.id,
                    BlockFlags::empty(),
                );
                world.set_block_state(
                    &TARGET,
                    Block::GOLD_BLOCK.default_state.id,
                    BlockFlags::empty(),
                );
            }
        })
    }
}

fn java_block_states(
    packets: &[pumpkin_protocol::RawPacket],
    pos: BlockPos,
) -> Result<Vec<i32>, Box<dyn std::error::Error>> {
    let mut states = Vec::new();
    for packet in packets
        .iter()
        .filter(|packet| packet.id == CBlockUpdate::to_id(CURRENT_MC_VERSION))
    {
        let mut update = packet.payload.as_ref();
        if update.get_block_pos(&CURRENT_MC_VERSION)? == pos {
            states.push(update.get_var_int()?.0);
        }
    }
    Ok(states)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn placement_sends_the_final_state_after_hooks_and_queued_updates() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY.set(Some(|registry| {
        registry.register_override(ReplaceAfterPlacement);
    }));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "PlacedHook")?;
    prepare_player(&player);
    let (client, observer, mut packets) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceAfterPlacementStat),
        EventPriority::Normal,
        None,
    );
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::DIRT));
    let java = player.client.java().ok_or("missing Java client")?;
    world.register_block_change(SUPPORT, Block::STONE.default_state.id);
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    let expected = Block::GOLD_BLOCK.default_state.id;
    assert_eq!(world.get_block_state_id(&TARGET), expected);
    assert_eq!(player.inventory().held_item().item_count, 1);
    world.flush_block_updates();
    java.try_send_packet(&CKeepAlive::new(73));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let answer =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73)
            .await?;
    let states = java_block_states(&answer, TARGET)?;
    let supports = java_block_states(&answer, SUPPORT)?;
    assert!(states.ends_with(&[i32::from(expected.as_u16()); 2]));
    assert!(supports.ends_with(&[i32::from(Block::IRON_BLOCK.default_state.id.as_u16()); 2]));
    assert_eq!(
        last_bedrock_updates(&mut packets, [SUPPORT, TARGET])?,
        [
            Some(BlockState::to_be_network_id(
                Block::IRON_BLOCK.default_state.id
            )),
            Some(BlockState::to_be_network_id(expected))
        ]
    );

    // When the clicked layer is replaced, the other predicted cell is still above it.
    world.set_block_state(&TARGET, Block::SNOW.default_state.id, BlockFlags::empty());
    world.register_block_change(TARGET.up(), Block::AIR.default_state.id);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::BRICKS));
    java.handle_use_item_on(&player, &use_item_on(TARGET, Hand::Right), &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::BRICKS);
    assert!(player.inventory().held_item().is_empty());
    world.flush_block_updates();
    java.try_send_packet(&CKeepAlive::new(76));
    let answer =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 76)
            .await?;
    let above = java_block_states(&answer, TARGET.up())?;
    // The queued pair can be batched in one section update after the direct correction.
    assert_eq!(above.last(), Some(&i32::from(expected.as_u16())));
    assert_eq!(
        last_bedrock_update(&mut packets, TARGET.up())?,
        Some(BlockState::to_be_network_id(expected))
    );

    for (container, item, marker) in [
        (&Block::COMPOSTER, &Item::HAY_BLOCK, 74),
        (&Block::DECORATED_POT, &Item::ARROW, 75),
    ] {
        world.set_block_state(&SUPPORT, container.default_state.id, BlockFlags::NOTIFY_ALL);
        player.inventory().set_held_item(ItemStack::new(2, item));
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        assert_eq!(world.get_block_state_id(&SUPPORT), expected);
        assert_eq!(player.inventory().held_item().item_count, 1);
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(item.id)),
            1
        );
        world.flush_block_updates();
        java.try_send_packet(&CKeepAlive::new(marker));
        let answer = test_support::read_java_packets_through_marker(
            &mut decoder,
            CURRENT_MC_VERSION,
            marker,
        )
        .await?;
        assert_eq!(
            java_block_states(&answer, SUPPORT)?.last(),
            Some(&i32::from(expected.as_u16()))
        );
        assert_eq!(
            last_bedrock_update(&mut packets, SUPPORT)?,
            Some(BlockState::to_be_network_id(expected))
        );
    }
    let remaining = player.inventory().held_item();
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert!(player.inventory().held_item().are_equal(&remaining));
    assert_eq!(world.get_block_state_id(&SUPPORT), expected);
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_placement_repairs_only_delivered_states_without_queuing_block_entity_data()
-> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let edge = BlockPos::new(15, 63, 8);
    let adjacent = edge.offset(BlockDirection::East.to_offset());
    world
        .level
        .loaded_chunks
        .insert(adjacent.chunk_position(), ChunkData::empty_sync(1, 0));
    world.set_block_state(
        &edge,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    assert!(world.get_block_entity(&edge).is_some());
    assert!(world.is_loaded(&adjacent));
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "EdgeBuilder")?;
    prepare_player(&player);
    player.get_entity().set_pos(Vector3::new(14.5, 64.0, 7.5));
    player.gamemode.store(GameMode::Spectator);
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::DIRT));
    let java = player.client.java().ok_or("missing Java client")?;
    let mut packet = use_item_on(edge, Hand::Right);
    packet.face = VarInt(BlockDirection::East.to_index().into());
    java.handle_use_item_on(&player, &packet, &server)?;
    assert!(java.pending_block_entity_resync.lock().unwrap().is_empty());
    java.try_send_packet(&CKeepAlive::new(73));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let answer =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73)
            .await?;
    let blocks = answer
        .iter()
        .filter(|packet| packet.id == CBlockUpdate::to_id(CURRENT_MC_VERSION))
        .map(|packet| packet.payload.as_ref().get_block_pos(&CURRENT_MC_VERSION))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(blocks, [edge]);
    assert!(
        answer
            .iter()
            .any(|packet| packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION))
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_spectator_prediction_is_corrected_before_survival_retry() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "Spectator")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("missing Java client")?;
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_held_item(source.clone());
    let mut packet = use_item_on(SUPPORT, Hand::Right);
    player.gamemode.store(GameMode::Spectator);
    java.handle_use_item_on(&player, &packet, &server)?;
    player.process_inbound_packets();
    java.try_send_packet(&CKeepAlive::new(73));
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert!(player.inventory().held_item().are_equal(&source));
    assert_java_slot_correction(peer, 0, Some(Block::AIR.default_state.id)).await?;

    player.gamemode.store(GameMode::Survival);
    packet.sequence = 18.into();
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::DIRT.id)),
        1
    );
    let current = player.inventory().held_item();
    assert_eq!(current.uid, source.uid);
    assert_eq!(current.item_count, 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_spectator_prediction_is_corrected_before_survival_retry() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_selected_slot(4);
    player.inventory().set_held_item(source.clone());
    while packets.try_recv().is_ok() {}
    let click = || bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0);
    let prediction = click();
    player.gamemode.store(GameMode::Spectator);
    client.handle_inventory_action_with_id(&player, prediction, Some(source.uid));
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert!(player.inventory().held_item().are_equal(&source));
    assert_bedrock_correction(
        &mut packets,
        WINDOW_ID_INVENTORY as u32,
        4,
        &source,
        Some(Block::AIR.default_state.id),
        0,
    )?;

    player.gamemode.store(GameMode::Survival);
    client.handle_inventory_action_with_id(&player, click(), Some(source.uid));
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::DIRT.id)),
        1
    );
    let current = player.inventory().held_item();
    assert_eq!(current.uid, source.uid);
    assert_eq!(current.item_count, 1);
    assert_bedrock_correction(
        &mut packets,
        WINDOW_ID_INVENTORY as u32,
        4,
        &current,
        None,
        0,
    )?;
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bedrock_prediction_only_repairs_reachable_tracked_blocks() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_selected_slot(4);
    player.inventory().set_held_item(source.clone());
    player.gamemode.store(GameMode::Spectator);
    let edge = BlockPos::new(15, 63, 8);
    let across = edge.offset(BlockDirection::East.to_offset());
    let air = BlockState::to_be_network_id(Block::AIR.default_state.id);
    for (x, clicked, face, expected) in [
        (1.0, SUPPORT, 5, vec![]),
        (14.5, edge, 5, vec![(edge, air)]),
        (14.5, across, 5, vec![]),
        (14.5, across, 4, vec![(edge, air)]),
    ] {
        player.get_entity().set_pos(Vector3::new(x, 64.0, 7.5));
        let mut click = bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 7);
        let TransactionData::UseItem(data) = &mut click.transaction_data else {
            return Err("Expected a block use transaction".into());
        };
        data.block_position = clicked;
        data.block_face = face;
        while packets.try_recv().is_ok() {}
        client.handle_inventory_action_with_id(&player, click, Some(source.uid));
        let blocks = assert_bedrock_correction(
            &mut packets,
            WINDOW_ID_INVENTORY as u32,
            4,
            &source,
            None,
            7,
        )?;
        assert_eq!(blocks, expected);
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct WaxOnPass;

impl BlockMetadata for WaxOnPass {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::COPPER_BLOCK.id])
    }
}

impl BlockBehaviour for WaxOnPass {
    fn use_with_item(
        &self,
        args: crate::block::UseWithItemArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        *args.item_stack = ItemStack::new(1, &Item::HONEYCOMB);
        crate::block::registry::BlockActionResult::Pass
    }
}

#[tokio::test]
async fn java_credits_the_item_dispatched_after_a_block_callback() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY
        .set(Some(|registry| registry.register_override(WaxOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::COPPER_BLOCK.default_state.id,
        BlockFlags::empty(),
    );
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "WaxBuilder")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("missing Java client")?;
    for (target, credits) in [(&Block::AIR, 0), (&Block::BRICKS, 1)] {
        player
            .inventory()
            .set_held_item(ItemStack::new(1, &Item::BRICKS));
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        assert_eq!(world.get_block(&SUPPORT), &Block::WAXED_COPPER_BLOCK);
        assert_eq!(world.get_block(&TARGET), target);
        assert!(player.inventory().held_item().is_empty());
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::HONEYCOMB.id)),
            1
        );
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::BRICKS.id)),
            credits
        );
    }
    server.shutdown().await;
    Ok(())
}

struct EditOnPass;

impl BlockMetadata for EditOnPass {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::STONE.id])
    }
}

impl BlockBehaviour for EditOnPass {
    fn use_with_item(
        &self,
        args: crate::block::UseWithItemArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        if args.item_stack.item == &Item::FEATHER || args.item_stack.item == &Item::FLINT {
            args.item_stack.set_custom_name("Edited".into());
            args.world.set_block_state(
                args.position,
                Block::DECORATED_POT.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            if args.item_stack.item == &Item::FLINT {
                return crate::block::registry::BlockActionResult::PassToDefaultBlockAction;
            }
        } else if args.item_stack.item == &Item::OAK_BOAT || args.item_stack.item == &Item::BRICKS {
            *args.item_stack = ItemStack::new(1, &Item::STICK);
        } else if args.item_stack.item == &Item::COBBLESTONE {
            args.world.set_block_state(
                args.position,
                Block::DIRT.default_state.id,
                BlockFlags::empty(),
            );
        } else if args.item_stack.item == &Item::STICK
            || args.item_stack.item == &Item::BONE
            || args.item_stack.item == &Item::MINECART
        {
            args.item_stack.set_custom_name("Edited".into());
            if args.item_stack.item == &Item::BONE {
                args.world.set_block_state(
                    args.position,
                    Block::COBBLESTONE.default_state.id,
                    BlockFlags::empty(),
                );
            }
        }
        crate::block::registry::BlockActionResult::Pass
    }
}

impl crate::item::ItemMetadata for EditOnPass {
    fn ids() -> Box<[u16]> {
        Box::new([
            Item::ARROW.id,
            Item::DIRT.id,
            Item::COBBLESTONE.id,
            Item::STONE.id,
        ])
    }
}

impl crate::item::ItemBehaviour for EditOnPass {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn use_on_block(
        &self,
        stack: &mut ItemStack,
        player: &Player,
        position: BlockPos,
        _: BlockDirection,
        _: Vector3<f32>,
        block: &Block,
        _: &Server,
    ) -> crate::block::registry::BlockActionResult {
        if stack.item == &Item::STONE {
            *stack = ItemStack::new(1, &Item::STICK);
            player.world().set_block_state(
                &position.up(),
                Block::COBBLESTONE.default_state.id,
                BlockFlags::empty(),
            );
            return crate::block::registry::BlockActionResult::Pass;
        }
        if stack.item == &Item::DIRT && stack.item_count == 1 {
            stack.decrement(1);
            return crate::block::registry::BlockActionResult::Pass;
        }
        if stack.item == &Item::COBBLESTONE {
            let replacement = if block == &Block::SNOW {
                &Block::SNOW
            } else {
                &Block::WATER
            };
            player.world().set_block_state(
                &position,
                replacement.default_state.id,
                BlockFlags::empty(),
            );
            return crate::block::registry::BlockActionResult::Pass;
        }
        if stack.item == &Item::ARROW {
            player.world().set_block_state(
                &position,
                Block::COBBLESTONE.default_state.id,
                BlockFlags::empty(),
            );
        }
        stack.set_custom_name("Edited".into());
        crate::block::registry::BlockActionResult::Pass
    }
}

struct EditBeforeDefault(AtomicBool);

impl BlockMetadata for EditBeforeDefault {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::STONE.id])
    }
}

impl BlockBehaviour for EditBeforeDefault {
    fn use_with_item(
        &self,
        args: crate::block::UseWithItemArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        use crate::block::registry::BlockActionResult;
        if args.item_stack.is_empty() {
            return BlockActionResult::Pass;
        }
        if args.item_stack.item == &Item::STICK {
            args.item_stack.decrement(1);
            return BlockActionResult::Pass;
        }
        args.item_stack.set_custom_name("Edited".into());
        BlockActionResult::PassToDefaultBlockAction
    }

    fn normal_use(
        &self,
        args: crate::block::NormalUseArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        let inventory = args.player.inventory();
        if inventory.held_item().item == &Item::BONE {
            inventory.set_held_item(ItemStack::new(3, &Item::STICK));
        } else if inventory.get_selected_slot() == 0 && self.0.fetch_xor(true, Ordering::Relaxed) {
            inventory.set_selected_slot(1);
        }
        crate::block::registry::BlockActionResult::Success
    }
}

#[tokio::test]
async fn block_pass_preserves_inventory_edits_only_for_the_original_hand() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY.set(Some(|registry| {
        registry.register_override(EditBeforeDefault(AtomicBool::new(true)));
    }));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "JavaPass")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("missing Java client")?;
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::STICK));
    for _ in 0..2 {
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        assert!(player.inventory().held_item().is_empty());
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
    }

    let builder = crate::entity::player::simulated_player::SimulatedPlayer::new(
        player.clone(),
        Arc::downgrade(&server),
    );
    for simulated in [false, true] {
        let inventory = player.inventory();
        inventory.set_selected_slot(0);
        let mut expected = ItemStack::new(2, &Item::ARROW);
        inventory.set_held_item(expected.clone());
        for selected in [1, 0] {
            inventory.set_selected_slot(0);
            if simulated {
                builder.use_block_face(&SUPPORT, BlockDirection::Up, Hand::Right)?;
            } else {
                java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
            }
            assert_eq!(inventory.get_selected_slot(), selected);
            if selected == 0 {
                expected.set_custom_name("Edited".into());
            }
            let current = inventory.get_slot(0);
            assert_eq!(current.uid, expected.uid);
            assert!(current.are_equal(&expected));
        }
    }

    let (client, player, _packets) = bedrock_builder(&server, &world).await?;
    player.inventory().set_selected_slot(4);
    for item in [&Item::ARROW, &Item::BONE] {
        let source = ItemStack::new(2, item);
        player.inventory().set_held_item(source.clone());
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0),
            Some(source.uid),
        );
        let current = player.inventory().held_item();
        if item == &Item::BONE {
            assert_eq!(current.item, &Item::STICK);
            assert_eq!(current.item_count, 3);
            assert!(current.get_custom_name().is_none());
        } else {
            let mut expected = source;
            expected.set_custom_name("Edited".into());
            assert_eq!(current.uid, expected.uid);
            assert!(current.are_equal(&expected));
        }
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_placement_waits_for_the_item_cooldown_to_expire() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Cooldown")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("missing Java client")?;
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_held_item(source.clone());
    let group = Item::DIRT.registry_key.to_string();
    player.start_cooldown(group.clone(), 1);
    assert!(player.is_on_cooldown(&group));
    let packet = use_item_on(SUPPORT, Hand::Right);
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::DIRT.id));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert!(player.inventory().held_item().are_equal(&source));
    assert_eq!(uses(), 0);
    player.tick_counter.fetch_add(1, Ordering::Relaxed);
    assert!(!player.is_on_cooldown(&group));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(uses(), 1);
    server.shutdown().await;
    Ok(())
}

struct AddSnowOnPass(AtomicBool);

impl BlockMetadata for AddSnowOnPass {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::STONE.id])
    }
}

impl BlockBehaviour for AddSnowOnPass {
    fn use_with_item(
        &self,
        args: crate::block::UseWithItemArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        if self.0.swap(false, Ordering::Relaxed) {
            args.world
                .set_block_state(&TARGET, Block::SNOW.default_state.id, BlockFlags::empty());
        }
        crate::block::registry::BlockActionResult::Pass
    }
}

#[tokio::test]
async fn java_placement_preserves_new_adjacent_snow_until_the_next_click() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY.set(Some(|registry| {
        registry.register_override(AddSnowOnPass(AtomicBool::new(true)));
    }));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SnowClick")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("missing Java client")?;
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_held_item(source.clone());
    for (expected, count) in [(&Block::SNOW, 2), (&Block::DIRT, 1)] {
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        assert_eq!(world.get_block(&TARGET), expected);
        let held = player.inventory().held_item();
        assert_eq!(held.uid, source.uid);
        assert_eq!((held.item, held.item_count), (&Item::DIRT, count));
    }
    server.shutdown().await;
    Ok(())
}

struct CopyOnPass(AtomicBool);

impl BlockMetadata for CopyOnPass {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::STONE.id])
    }
}

impl BlockBehaviour for CopyOnPass {
    fn use_with_item(
        &self,
        args: crate::block::UseWithItemArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        if self.0.swap(false, Ordering::Relaxed) {
            let copy = args.item_stack.copy_with_count(args.item_stack.item_count);
            assert_ne!(copy.uid, args.item_stack.uid);
            assert!(copy.are_equal(args.item_stack));
            *args.item_stack = copy;
        }
        crate::block::registry::BlockActionResult::Pass
    }
}

#[tokio::test]
async fn java_placement_rejects_an_identical_working_copy_with_a_new_uid() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY.set(Some(|registry| {
        registry.register_override(CopyOnPass(AtomicBool::new(true)));
    }));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "CopyBuilder")?;
    prepare_player(&player);
    let java = player.client.java().ok_or("missing Java client")?;
    let source = ItemStack::new(2, &Item::DIRT);
    player.inventory().set_held_item(source.clone());
    for (expected, count) in [(&Block::AIR, 2), (&Block::DIRT, 1)] {
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        assert_eq!(world.get_block(&TARGET), expected);
        let held = player.inventory().held_item();
        assert_eq!(held.uid, source.uid);
        assert_eq!((held.item, held.item_count), (&Item::DIRT, count));
    }
    server.shutdown().await;
    Ok(())
}

struct SwitchSlotOnPass(AtomicBool);

impl BlockMetadata for SwitchSlotOnPass {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::STONE.id])
    }
}

impl BlockBehaviour for SwitchSlotOnPass {
    fn use_with_item(
        &self,
        args: crate::block::UseWithItemArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        if self.0.swap(false, Ordering::Relaxed) {
            args.item_stack.set_custom_name("Edited".into());
            args.player.inventory().set_selected_slot(1);
        }
        crate::block::registry::BlockActionResult::Pass
    }
}

#[tokio::test]
async fn java_pass_discards_non_block_edits_after_a_slot_switch() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY.set(Some(|registry| {
        registry.register_override(SwitchSlotOnPass(AtomicBool::new(true)));
    }));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "JavaSwitch")?;
    prepare_player(&player);
    listen_for_block_use(&player)?;
    let java = player.client.java().ok_or("missing Java client")?;
    let inventory = player.inventory();
    let source = ItemStack::new(2, &Item::STICK);
    inventory.set_selected_slot(0);
    inventory.set_held_item(source.clone());
    for selected in [1, 0] {
        inventory.set_selected_slot(0);
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        assert_eq!(inventory.get_selected_slot(), selected);
        let current = inventory.get_slot(0);
        assert_eq!(current.uid, source.uid);
        assert!(current.are_equal(&source));
        assert!(current.get_custom_name().is_none());
        assert!(!block_use_awarded(&player));
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn simulated_placement_discards_edits_after_a_slot_switch() -> TestResult {
    use crate::entity::player::simulated_player::SimulatedPlayer;
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY.set(Some(|registry| {
        registry.register_override(SwitchSlotOnPass(AtomicBool::new(true)));
    }));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SimSwitch")?;
    prepare_player(&player);
    let source = ItemStack::new(2, &Item::DIRT);
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_held_item(source.clone());
    let builder = SimulatedPlayer::new(player.clone(), Arc::downgrade(&server));
    let place = || builder.use_block_face(&SUPPORT, BlockDirection::Up, Hand::Right);
    assert!(place().is_err());
    assert_eq!(inventory.get_selected_slot(), 1);
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    let current = inventory.get_slot(0);
    assert_eq!(current.uid, source.uid);
    assert!(current.are_equal(&source));
    inventory.set_selected_slot(0);
    place()?;
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    let remainder = inventory.held_item();
    assert_eq!(remainder.uid, source.uid);
    assert_eq!(remainder.item_count, 1);
    assert!(remainder.get_custom_name().is_none());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn simulated_placement_preserves_a_replaced_support_until_the_next_click() -> TestResult {
    use crate::entity::player::simulated_player::SimulatedPlayer;
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY
        .set(Some(|registry| registry.register_override(EditOnPass)));
    crate::item::items::CONFIGURE_REGISTRY.set(Some(|registry| registry.register(EditOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SimBuilder")?;
    prepare_player(&player);
    world.set_block_state(
        &SUPPORT.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
    let mut snow = SnowLikeProperties::from_state_id(Block::SNOW.default_state.id);
    snow.layers = 2;
    let builder = SimulatedPlayer::new(player.clone(), Arc::downgrade(&server));
    let place = || builder.use_block_face(&SUPPORT, BlockDirection::Up, Hand::Right);
    // The block callback replaces stone with dirt. The item callback would overwrite it with water.
    world.set_block_state(&SUPPORT, Block::STONE.default_state.id, BlockFlags::empty());
    let (client, observer, mut packets) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    world.register_block_change(SUPPORT, Block::STONE.default_state.id);
    let source = ItemStack::new(2, &Item::COBBLESTONE);
    player.inventory().set_held_item(source.clone());
    assert!(place().is_err());
    assert_eq!(world.get_block(&SUPPORT), &Block::DIRT);
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert_eq!(builder.held_item(Hand::Right).uid, source.uid);
    assert!(builder.held_item(Hand::Right).are_equal(&source));
    world.flush_block_updates();
    assert_eq!(
        last_bedrock_update(&mut packets, SUPPORT)?,
        Some(BlockState::to_be_network_id(Block::DIRT.default_state.id))
    );
    client.clear_player();
    client.close().await;
    for (initial, replacement) in [
        (Block::DIRT.default_state.id, Block::WATER.default_state.id),
        (snow.to_state_id(&Block::SNOW), Block::SNOW.default_state.id),
    ] {
        world.set_block_state(&SUPPORT, initial, BlockFlags::empty());
        assert_eq!(world.get_block_state_id(&SUPPORT), initial);
        let source = ItemStack::new(2, &Item::COBBLESTONE);
        player.inventory().set_held_item(source.clone());
        assert!(place().is_err());
        assert_eq!(world.get_block_state_id(&SUPPORT), replacement);
        let held = builder.held_item(Hand::Right);
        assert_eq!(held.uid, source.uid);
        assert!(held.are_equal(&source));
        place()?;
        assert_eq!(world.get_block(&SUPPORT), &Block::COBBLESTONE);
        assert_eq!(builder.held_item(Hand::Right).item_count, 1);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn java_repairs_a_predicted_placement_after_conversion_to_a_stick() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::item::items::CONFIGURE_REGISTRY.set(Some(|registry| registry.register(EditOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "StoneEdit")?;
    prepare_player(&player);
    listen_for_block_use(&player)?;
    let (client, observer, mut packets) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    let java = player.client.java().ok_or("missing Java client")?;
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::STONE));
    world.register_block_change(TARGET, Block::AIR.default_state.id);
    let packet = use_item_on(SUPPORT, Hand::Right);
    java.handle_use_item_on(&player, &packet, &server)?;
    let held = player.inventory().held_item();
    assert_eq!((held.item, held.item_count), (&Item::STICK, 1));
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::STONE.id)),
        0
    );
    assert!(!block_use_awarded(&player));
    let expected = Block::COBBLESTONE.default_state.id;
    assert_eq!(world.get_block_state_id(&TARGET), expected);
    world.flush_block_updates();
    java.try_send_packet(&CKeepAlive::new(73));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let answer =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73)
            .await?;
    let mut states = Vec::new();
    for packet in answer
        .iter()
        .filter(|packet| packet.id == CBlockUpdate::to_id(CURRENT_MC_VERSION))
    {
        let mut update = packet.payload.as_ref();
        if update.get_block_pos(&CURRENT_MC_VERSION)? == TARGET {
            states.push(update.get_var_int()?.0);
        }
    }
    assert_eq!(states, [i32::from(expected.as_u16()); 2]);
    assert_eq!(
        last_bedrock_update(&mut packets, TARGET)?,
        Some(BlockState::to_be_network_id(expected))
    );
    world.set_block_state(&TARGET, Block::AIR.default_state.id, BlockFlags::empty());
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::GOLD_BLOCK));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::GOLD_BLOCK);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert!(block_use_awarded(&player));
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn java_inventory_only_pass_does_not_award_item_use_on_a_replacement() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::item::items::CONFIGURE_REGISTRY.set(Some(|registry| registry.register(EditOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "ArrowEdit")?;
    prepare_player(&player);
    listen_for_block_use(&player)?;
    let java = player.client.java().ok_or("missing Java client")?;
    let mut arrows = ItemStack::new(2, &Item::ARROW);
    player.inventory().set_held_item(arrows.clone());
    let packet = use_item_on(SUPPORT, Hand::Right);
    java.handle_use_item_on(&player, &packet, &server)?;
    arrows.set_custom_name("Edited".into());
    assert!(player.inventory().held_item().are_equal(&arrows));
    assert_eq!(world.get_block(&SUPPORT), &Block::COBBLESTONE);
    assert!(!block_use_awarded(&player));
    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert!(block_use_awarded(&player));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn java_keeps_inventory_edits_without_using_a_new_pot_until_the_next_click() -> TestResult {
    for item in [&Item::FEATHER, &Item::FLINT] {
        let folder = tempfile::tempdir()?;
        crate::block::registry::CONFIGURE_REGISTRY
            .set(Some(|registry| registry.register_override(EditOnPass)));
        let server = test_support::server(&folder).await?;
        let world = placement_world(&server);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "PotEdit")?;
        prepare_player(&player);
        listen_for_block_use(&player)?;
        let java = player.client.java().ok_or("missing Java client")?;
        let mut expected = ItemStack::new(2, item);
        player.inventory().set_held_item(expected.clone());
        let packet = use_item_on(SUPPORT, Hand::Right);
        java.handle_use_item_on(&player, &packet, &server)?;
        expected.set_custom_name("Edited".into());
        let current = player.inventory().held_item();
        assert_eq!(current.uid, expected.uid);
        assert!(current.are_equal(&expected));
        let pot = world
            .get_block_entity(&SUPPORT)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing replacement pot")?;
        assert!(pot.is_empty());
        assert!(!block_use_awarded(&player));
        java.handle_use_item_on(&player, &packet, &server)?;
        expected.decrement(1);
        assert!(pot.get_stack(0).are_equal(&expected));
        assert!(player.inventory().held_item().are_equal(&expected));
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn bedrock_keeps_a_block_edit_when_a_minecart_fails_off_rail() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY
        .set(Some(|registry| registry.register_override(EditOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, _packets) = bedrock_builder(&server, &world).await?;
    player.inventory().set_selected_slot(4);
    let mut cart = ItemStack::new(1, &Item::MINECART);
    player.inventory().set_held_item(cart.clone());
    let before = world.entities.load().len();
    let click = |stack: &ItemStack| {
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(stack, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0),
            Some(stack.uid),
        );
    };
    click(&cart);
    cart.set_custom_name("Edited".into());
    let current = player.inventory().held_item();
    assert_eq!(current.uid, cart.uid);
    assert!(current.are_equal(&cart));
    assert_eq!(world.entities.load().len(), before);
    assert_eq!(world.get_block(&SUPPORT), &Block::STONE);
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    world.set_block_state(
        &SUPPORT.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
    world.set_block_state(&SUPPORT, Block::RAIL.default_state.id, BlockFlags::empty());
    click(&current);
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(world.entities.load().len(), before + 1);
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bedrock_does_not_credit_a_block_converted_to_a_stick_on_pass() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY
        .set(Some(|registry| registry.register_override(EditOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, _packets) = bedrock_builder(&server, &world).await?;
    player.inventory().set_selected_slot(4);
    let uses = |item: &Item| player.get_stat(StatisticCategory::Used, i32::from(item.id));
    for (support, target, credits) in [
        (&Block::STONE, &Block::AIR, 0),
        (&Block::COBBLESTONE, &Block::BRICKS, 1),
    ] {
        world.set_block_state(&SUPPORT, support.default_state.id, BlockFlags::empty());
        let source = ItemStack::new(1, &Item::BRICKS);
        player.inventory().set_held_item(source.clone());
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0),
            Some(source.uid),
        );
        let held = player.inventory().held_item();
        if credits == 0 {
            assert_eq!((held.item, held.item_count), (&Item::STICK, 1));
        } else {
            assert!(held.is_empty());
        }
        assert_eq!(world.get_block(&TARGET), target);
        assert_eq!(uses(&Item::STICK), 0);
        assert_eq!(uses(&Item::BRICKS), credits);
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bedrock_pass_keeps_inventory_edits_without_placing_an_edited_block() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY
        .set(Some(|registry| registry.register_override(EditOnPass)));
    crate::item::items::CONFIGURE_REGISTRY.set(Some(|registry| registry.register(EditOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    player.inventory().set_selected_slot(4);
    for (item, count) in [
        (&Item::DIRT, 2),
        (&Item::DIRT, 1),
        (&Item::STICK, 2),
        (&Item::BONE, 2),
        (&Item::ARROW, 2),
    ] {
        world.set_block_state(&SUPPORT, Block::STONE.default_state.id, BlockFlags::empty());
        let source = ItemStack::new(count, item);
        player.inventory().set_held_item(source.clone());
        while packets.try_recv().is_ok() {}
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0),
            Some(source.uid),
        );
        let mut expected = source;
        if item != &Item::DIRT {
            expected.set_custom_name("Edited".into());
        }
        assert!(
            player.inventory().held_item().are_equal(&expected),
            "{} x{count}",
            item.registry_key
        );
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
        let blocks = assert_bedrock_correction(
            &mut packets,
            WINDOW_ID_INVENTORY as u32,
            4,
            &expected,
            None,
            0,
        )?;
        let support = if item == &Item::ARROW || item == &Item::BONE {
            &Block::COBBLESTONE
        } else {
            &Block::STONE
        };
        assert_eq!(world.get_block(&SUPPORT), support);
        assert_eq!(
            blocks,
            [
                (
                    SUPPORT,
                    BlockState::to_be_network_id(support.default_state.id)
                ),
                (
                    TARGET,
                    BlockState::to_be_network_id(Block::AIR.default_state.id)
                ),
            ]
        );
    }
    world.set_block_state(&SUPPORT, Block::STONE.default_state.id, BlockFlags::empty());
    player.get_entity().set_rotation(0.0, 60.0);
    let before = world.entities.load().len();
    for item in [&Item::OAK_BOAT, &Item::SPRUCE_BOAT] {
        let boat = ItemStack::new(1, item);
        player.inventory().set_held_item(boat.clone());
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&boat, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0),
            Some(boat.uid),
        );
        let current = player.inventory().held_item();
        let uses = player.get_stat(StatisticCategory::Used, i32::from(item.id));
        if item == &Item::OAK_BOAT {
            assert_eq!((current.item, current.item_count), (&Item::STICK, 1));
            assert_eq!(world.entities.load().len(), before);
            assert_eq!(uses, 0);
        } else {
            assert!(current.is_empty());
            assert_eq!(world.entities.load().len(), before + 1);
            assert_eq!(uses, 1);
        }
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

async fn bedrock_builder(
    server: &Arc<Server>,
    world: &Arc<World>,
) -> Result<
    (
        Arc<BedrockClient>,
        Arc<Player>,
        tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    ),
    Box<dyn std::error::Error>,
> {
    let (client, packets) = BedrockClient::test_outgoing_queue(server).await?;
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client.clone())),
        GameProfile {
            id: uuid::Uuid::new_v4(),
            name: "BedrockBuilder".into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        },
        PlayerConfig::default(),
        world,
        GameMode::Survival,
    ));
    prepare_player(&player);
    client.set_player(player.clone());
    world.add_player(&player)?;

    Ok((client, player, packets))
}

fn bedrock_click(
    source: &ItemStack,
    hand: HandSlot,
    window: i32,
    slot: u32,
    legacy_request_id: i32,
) -> SInventoryTransaction {
    let mut predicted = source.clone();
    predicted.decrement(1);
    let legacy = legacy_request_id != 0;
    let (legacy_set_item_slots, actions) = if legacy {
        (
            vec![LegacySetItemSlot {
                container_id: window as u8,
                slots: vec![slot as u8],
            }],
            vec![],
        )
    } else {
        (
            vec![],
            vec![InventoryAction {
                source_type: 0,
                window_id: Some(window),
                source_flags: None,
                inventory_slot: slot,
                old_item: NetworkItemDescriptor::from(source),
                new_item: NetworkItemDescriptor::from(&predicted),
            }],
        )
    };
    SInventoryTransaction {
        legacy_request_id: legacy_request_id.into(),
        legacy_set_item_slots,
        has_value: !legacy,
        actions,
        transaction_type: 2u32.into(),
        transaction_data: TransactionData::UseItem(UseItemTransactionData {
            action_type: 0.into(),
            trigger_type: 1,
            block_position: SUPPORT,
            block_face: 1,
            hot_bar_slot: 4.into(),
            hand,
            item_in_hand: NetworkItemDescriptor::from(source),
            player_position: Vector3::new(8.5, 64.0, 7.5),
            click_position: Vector3::new(0.5, 1.0, 0.5),
            block_runtime_id: 0u32.into(),
            client_prediction: 1,
            client_cooldown_state: 0,
        }),
    }
}

struct SwapRaycastItemOnce(AtomicBool);

impl SwapRaycastItemOnce {
    fn replace(&self, player: &Player) {
        if self.0.swap(false, Ordering::Relaxed) {
            let inventory = player.inventory();
            let held = inventory.off_hand_item();
            inventory.set_stack_in_hand(Hand::Left, held.copy_with_count(held.item_count));
        }
    }
}

impl EventRwHandler<PlayerInteractEvent> for SwapRaycastItemOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.replace(&event.player) })
    }
}

impl EventRwHandler<PlayerItemConsumeEvent> for SwapRaycastItemOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerItemConsumeEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.replace(&event.player) })
    }
}

struct RefillRaycastHand(&'static Item);

impl EventRwHandler<PlayerStatisticIncrementEvent> for RefillRaycastHand {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.statistic_id == format!("Used:{}", self.0.id) {
                let inventory = event.player.inventory();
                assert!(inventory.off_hand_item().is_empty());
                inventory.set_slot(PlayerInventory::OFF_HAND_SLOT, ItemStack::new(1, self.0));
            }
        })
    }
}

fn assert_empty_helmet(player: &Player) {
    assert!(
        player
            .inventory()
            .entity_equipment
            .lock()
            .unwrap()
            .get(&pumpkin_data::data_component_impl::EquipmentSlot::HEAD)
            .is_empty()
    );
}

fn prepare_raycast_hand(
    server: &Arc<Server>,
    item: &'static Item,
    bedrock: bool,
) -> Result<ItemStack, Box<dyn std::error::Error>> {
    let swap = Arc::new(SwapRaycastItemOnce(AtomicBool::new(true)));
    if bedrock {
        server
            .plugin_manager
            .register_blocking::<PlayerInteractEvent, _>(swap, EventPriority::Normal, None);
    } else {
        server
            .plugin_manager
            .register_blocking::<PlayerItemConsumeEvent, _>(swap, EventPriority::Normal, None);
    }
    let mut initial = ItemStack::new(1, item);
    if item == &Item::OAK_BOAT {
        let helmet = ItemStack::new(1, &Item::IRON_HELMET);
        initial.set_data_component(
            helmet
                .get_data_component::<pumpkin_data::data_component_impl::EquippableImpl>()
                .ok_or("missing helmet equipment component")?
                .clone(),
        );
    }
    Ok(initial)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raycast_placement_waits_for_a_new_click_after_an_identical_hand_replacement() -> TestResult
{
    for (item, target) in [
        (&Item::OAK_BOAT, &Block::AIR),
        (&Item::LILY_PAD, &Block::LILY_PAD),
        (&Item::FROGSPAWN, &Block::FROGSPAWN),
    ] {
        for bedrock in [false, true] {
            check_raycast_retry(item, target, bedrock).await?;
        }
    }
    Ok(())
}

async fn check_raycast_retry(
    item: &'static Item,
    target: &'static Block,
    bedrock: bool,
) -> TestResult {
    use pumpkin_protocol::java::server::play::SUseItem;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    if target != &Block::AIR {
        world.set_block_state(&SUPPORT, Block::WATER.default_state.id, BlockFlags::empty());
    }
    let mut java_peer = None;
    let mut bedrock_connection = None;
    let player = if bedrock {
        let (client, player, packets) = bedrock_builder(&server, &world).await?;
        bedrock_connection = Some((client, packets));
        player
    } else {
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "BoatBuilder")?;
        prepare_player(&player);
        java_peer = Some(peer);
        player
    };
    player.get_entity().set_rotation(0.0, 60.0);
    let initial = prepare_raycast_hand(&server, item, bedrock)?;
    player
        .inventory()
        .set_stack_in_hand(Hand::Left, initial.clone());
    let before = world.entities.load().len();
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(item.id));
    for sequence in [1, 2] {
        if let Some((client, _)) = &bedrock_connection {
            let held = player.inventory().off_hand_item();
            let mut packet = bedrock_click(&held, HandSlot::Offhand, WINDOW_ID_OFF_HAND, 0, 0);
            if let TransactionData::UseItem(data) = &mut packet.transaction_data {
                data.action_type = 1.into();
            }
            client.handle_inventory_action_with_id(&player, packet, Some(held.uid));
        } else {
            let java = player.client.java().ok_or("missing Java client")?;
            java.handle_use_item(
                &player,
                &SUseItem {
                    hand: i32::from(Hand::Left.packet_id()).into(),
                    sequence: sequence.into(),
                    yaw: 0.0,
                    pitch: 60.0,
                },
                &server,
            );
        }
        let current = player.inventory().off_hand_item();
        assert_empty_helmet(&player);
        if sequence == 1 {
            assert_ne!(current.uid, initial.uid);
            assert!(current.are_equal(&initial));
            assert_eq!(world.entities.load().len(), before);
            assert_eq!(world.get_block(&TARGET), &Block::AIR);
            assert_eq!(uses(), 0);
            if let Some((_, packets)) = &mut bedrock_connection {
                while packets.try_recv().is_ok() {}
                server.plugin_manager.register_blocking(
                    Arc::new(RefillRaycastHand(item)),
                    EventPriority::Normal,
                    None,
                );
            }
        } else {
            if let Some((_, packets)) = &mut bedrock_connection {
                assert_eq!((current.item, current.item_count), (item, 1));
                assert_bedrock_correction(
                    packets,
                    WINDOW_ID_OFF_HAND as u32,
                    0,
                    &current,
                    None,
                    0,
                )?;
            } else {
                assert!(current.is_empty());
            }
            assert_eq!(
                world.entities.load().len(),
                before + usize::from(item == &Item::OAK_BOAT)
            );
            assert_eq!(world.get_block(&TARGET), target);
            assert_eq!(uses(), 1);
        }
    }
    if let Some((client, _)) = bedrock_connection {
        client.clear_player();
        client.close().await;
    }
    drop(java_peer);
    server.shutdown().await;
    Ok(())
}

struct ReplaceBoatOnce {
    player: std::sync::Weak<Player>,
    pending: AtomicBool,
}

impl EventRwHandler<EntitySpawnEvent> for ReplaceBoatOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_type == pumpkin_data::entity::EntityType::OAK_BOAT.id.to_string()
                && self.pending.swap(false, Ordering::Relaxed)
                && let Some(player) = self.player.upgrade()
            {
                player
                    .inventory()
                    .set_stack_in_hand(Hand::Left, ItemStack::new(3, &Item::DIAMOND));
            }
        })
    }
}

struct RenameSpawnedBoat(std::sync::Weak<Player>, AtomicBool);

impl EventRwHandler<GenericGameEvent> for RenameSpawnedBoat {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.event_key == pumpkin_data::game_event::GameEvent::EntityPlace.name()
                && let Some(player) = self.0.upgrade()
            {
                let inventory = player.inventory();
                let mut boat = inventory.off_hand_item();
                assert_eq!((boat.item, boat.item_count), (&Item::OAK_BOAT, 1));
                let uid = boat.uid;
                boat.set_custom_name("Edited".into());
                inventory.set_stack_in_hand(Hand::Left, boat);
                assert_eq!(inventory.off_hand_item().uid, uid);
                self.1.store(true, Ordering::Relaxed);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_spawn_preserves_a_replaced_offhand_and_can_retry() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, _packets) = bedrock_builder(&server, &world).await?;
    player.get_entity().set_rotation(0.0, 60.0);
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceBoatOnce {
            player: Arc::downgrade(&player),
            pending: AtomicBool::new(true),
        }),
        EventPriority::Normal,
        None,
    );
    let rename = Arc::new(RenameSpawnedBoat(
        Arc::downgrade(&player),
        AtomicBool::new(false),
    ));
    server
        .plugin_manager
        .register_blocking(rename.clone(), EventPriority::Normal, None);
    let place = || {
        let mut boat = ItemStack::new(1, &Item::OAK_BOAT);
        boat.set_data_component(pumpkin_data::data_component_impl::UseCooldownImpl::new(
            1.0,
            Some("minecraft:boat_retry".into()),
        ));
        player
            .inventory()
            .set_stack_in_hand(Hand::Left, boat.clone());
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&boat, HandSlot::Offhand, WINDOW_ID_OFF_HAND, 0, 0),
            Some(boat.uid),
        );
    };
    let before = world.entities.load().len();
    place();
    let hand = player.inventory().off_hand_item();
    assert_eq!((hand.item, hand.item_count), (&Item::DIAMOND, 3));
    assert_eq!(world.entities.load().len(), before);
    assert!(!rename.1.load(Ordering::Relaxed));
    assert!(!player.is_on_cooldown("minecraft:boat_retry"));
    place();
    assert!(rename.1.load(Ordering::Relaxed));
    assert!(player.is_on_cooldown("minecraft:boat_retry"));
    assert!(player.inventory().off_hand_item().is_empty());
    assert_eq!(world.entities.load().len(), before + 1);
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_pot_insertion_uses_the_offhand_for_arrows() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let pot = world
        .get_block_entity(&SUPPORT)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing pot")?;
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    let inventory = player.inventory();
    inventory.set_selected_slot(4);
    assert!(inventory.held_item().is_empty());
    let arrows = ItemStack::new(3, &Item::ARROW);
    inventory.set_stack_in_hand(Hand::Left, arrows.clone());
    while packets.try_recv().is_ok() {}
    for count in 1..=2 {
        let source = inventory.off_hand_item();
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&source, HandSlot::Offhand, WINDOW_ID_OFF_HAND, 0, 0),
            Some(source.uid),
        );
        let stored = pot.get_stack(0);
        assert_eq!((stored.item, stored.item_count), (&Item::ARROW, count));
        assert!(inventory.held_item().is_empty());
        let current = inventory.off_hand_item();
        assert_eq!(current.uid, arrows.uid);
        assert_eq!(current.item_count, 3 - count);
        assert_bedrock_correction(
            &mut packets,
            WINDOW_ID_OFF_HAND as u32,
            0,
            &current,
            None,
            0,
        )?;
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct MoveIntoDroppedSlot(AtomicBool);

impl EventRwHandler<BlockPlaceEvent> for MoveIntoDroppedSlot {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPlaceEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                let inventory = event.player.inventory();
                assert!(inventory.get_slot(5).is_empty());
                inventory.set_slot(5, inventory.get_slot(4));
                inventory.set_slot(4, ItemStack::EMPTY.clone());
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_legacy_response_reports_the_slot_after_placement_listeners() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    server.plugin_manager.register_blocking(
        Arc::new(MoveIntoDroppedSlot(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    let inventory = player.inventory();
    inventory.set_selected_slot(4);
    let source = ItemStack::new(2, &Item::DIRT);
    inventory.set_slot(4, source.clone());
    inventory.set_slot(5, ItemStack::new(1, &Item::STICK));
    client.handle_inventory_action_with_id(
        &player,
        bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 5, 7),
        Some(source.uid),
    );
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert!(inventory.get_slot(4).is_empty());
    assert_eq!(inventory.get_slot(5).uid, source.uid);
    assert!(inventory.get_slot(5).are_equal(&source));
    let mut replies = 0;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) != CItemStackResponse::PACKET_ID {
            continue;
        }
        let mut wire = payload.as_ref();
        assert_eq!(VarUInt::read(&mut wire)?.0, 1);
        assert_eq!(u8::read(&mut wire)?, 0);
        assert_eq!(VarInt::read(&mut wire)?.0, 7);
        assert!(bool::read(&mut wire)?);
        assert_eq!(VarUInt::read(&mut wire)?.0, 1);
        assert_eq!(
            FullContainerName::read(&mut wire)?.container_name,
            ContainerName::Inventory
        );
        assert_eq!(VarUInt::read(&mut wire)?.0, 1);
        assert_eq!(u8::read(&mut wire)?, 5);
        assert_eq!(u8::read(&mut wire)?, 5);
        assert_eq!(u8::read(&mut wire)?, source.item_count);
        assert!(bool::read(&mut wire)?);
        assert_eq!(VarInt::read(&mut wire)?.0, source.uid.get());
        replies += 1;
    }
    assert_eq!(replies, 1);
    inventory.set_selected_slot(5);
    let mut click = bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 5, 0);
    if let TransactionData::UseItem(data) = &mut click.transaction_data {
        data.hot_bar_slot = 5.into();
    }
    client.handle_inventory_action_with_id(&player, click, Some(source.uid));
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    assert_eq!(inventory.get_slot(5).item_count, 1);
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct EndCreativeOnDrop(std::sync::Weak<Player>, AtomicBool);

impl EventRwHandler<EntitySpawnEvent> for EndCreativeOnDrop {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_type == pumpkin_data::entity::EntityType::ITEM.id.to_string()
                && let Some(player) = self.0.upgrade()
            {
                assert!(self.1.swap(false, Ordering::Relaxed));
                player.gamemode.store(GameMode::Survival);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_stops_creative_drops_if_a_listener_switches_to_survival() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, _packets) = bedrock_builder(&server, &world).await?;
    server.plugin_manager.register_blocking(
        Arc::new(EndCreativeOnDrop(
            Arc::downgrade(&player),
            AtomicBool::new(true),
        )),
        EventPriority::Normal,
        None,
    );
    let inventory = player.inventory();
    player.gamemode.store(GameMode::Creative);
    inventory.set_selected_slot(4);
    let source = ItemStack::new(2, &Item::DIRT);
    inventory.set_slot(4, source.clone());
    let click = || bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0);
    let mut packet = click();
    packet.actions = [&Item::STICK, &Item::APPLE]
        .into_iter()
        .map(|item| InventoryAction {
            source_type: 2,
            window_id: None,
            source_flags: Some(0),
            inventory_slot: 0,
            old_item: NetworkItemDescriptor::default(),
            new_item: NetworkItemDescriptor::from(&ItemStack::new(1, item)),
        })
        .collect();
    let entities = world.entities.load().len();
    client.handle_inventory_action_with_id(&player, packet, Some(source.uid));
    assert_eq!(player.gamemode.load(), GameMode::Survival);
    assert_eq!(world.entities.load().len(), entities);
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert_eq!(inventory.get_slot(4).uid, source.uid);
    assert!(inventory.get_slot(4).are_equal(&source));
    client.handle_inventory_action_with_id(&player, click(), Some(source.uid));
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    assert_eq!(inventory.get_slot(4).item_count, 1);
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct SwapOnDrop(std::sync::Weak<Player>);

impl EventRwHandler<EntitySpawnEvent> for SwapOnDrop {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_type == pumpkin_data::entity::EntityType::ITEM.id.to_string()
                && let Some(player) = self.0.upgrade()
            {
                assert!(player.player_screen_handler.try_lock().is_ok());
                let inventory = player.inventory();
                let source = inventory.get_slot(4);
                inventory.set_slot(4, inventory.get_slot(5));
                inventory.set_slot(5, source);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_drop_cannot_clear_a_placement_stack_moved_by_its_listener() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, _packets) = bedrock_builder(&server, &world).await?;
    server.plugin_manager.register_blocking(
        Arc::new(SwapOnDrop(Arc::downgrade(&player))),
        EventPriority::Normal,
        None,
    );
    let inventory = player.inventory();
    for (creative, already_moved, has_id) in [
        (false, true, false),
        (true, true, false),
        (false, true, true),
        (true, true, true),
        (false, false, true),
        (true, false, true),
    ] {
        player.gamemode.store(if creative {
            GameMode::Creative
        } else {
            GameMode::Survival
        });
        world.set_block_state(&TARGET, Block::AIR.default_state.id, BlockFlags::empty());
        inventory.set_selected_slot(4);
        let source = ItemStack::new(2, &Item::DIRT);
        let other = ItemStack::new(1, if has_id { &Item::DIAMOND } else { &Item::DIRT });
        if already_moved {
            inventory.set_slot(4, other.clone());
            inventory.set_slot(5, source.clone());
        } else {
            inventory.set_slot(4, source.clone());
            inventory.set_slot(5, other.clone());
        }
        let dropped = || player.get_stat(StatisticCategory::Dropped, i32::from(Item::DIAMOND.id));
        let before = dropped();
        let entities = world.entities.load().len();
        let mut packet = bedrock_click(
            &source,
            HandSlot::Mainhand,
            WINDOW_ID_INVENTORY,
            5,
            if creative { 0 } else { 7 },
        );
        if creative {
            packet.actions[0].old_item = NetworkItemDescriptor::from(&other);
            packet.actions[0].new_item = NetworkItemDescriptor::default();
            packet.actions.insert(
                0,
                InventoryAction {
                    source_type: 2,
                    window_id: None,
                    source_flags: Some(0),
                    inventory_slot: 0,
                    old_item: NetworkItemDescriptor::default(),
                    new_item: NetworkItemDescriptor::from(&other),
                },
            );
        }
        client.handle_inventory_action_with_id(&player, packet, has_id.then_some(source.uid));
        assert_eq!(inventory.get_slot(4).uid, other.uid);
        assert_eq!(inventory.get_slot(5).uid, source.uid);
        assert!(inventory.get_slot(5).are_equal(&source));
        assert_eq!(
            world.entities.load().len(),
            entities + usize::from(creative && !already_moved)
        );
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
        assert_eq!(dropped() - before, i32::from(creative && !already_moved));
        inventory.set_selected_slot(5);
        let mut click = bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 5, 0);
        if let TransactionData::UseItem(data) = &mut click.transaction_data {
            data.hot_bar_slot = 5.into();
        }
        client.handle_inventory_action_with_id(&player, click, has_id.then_some(source.uid));
        assert_eq!(world.get_block(&TARGET), &Block::DIRT);
        assert_eq!(
            inventory.get_slot(5).item_count,
            if creative { 2 } else { 1 }
        );
        assert_eq!(inventory.get_slot(4).uid, other.uid);
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct ReplaceOnItemSpawn {
    armed: AtomicBool,
    position: BlockPos,
    block: &'static Block,
    transfer: Option<(std::sync::Weak<Player>, Arc<World>)>,
}

impl EventRwHandler<EntitySpawnEvent> for ReplaceOnItemSpawn {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_type == pumpkin_data::entity::EntityType::ITEM.id.to_string()
                && self.armed.swap(false, Ordering::Relaxed)
            {
                event.world.flush_block_updates();
                event.world.set_block_state(
                    &self.position,
                    self.block.default_state.id,
                    BlockFlags::empty(),
                );
                if let Some((player, other)) = &self.transfer
                    && let Some(player) = player.upgrade()
                {
                    player.living_entity.entity.world.store(other.clone());
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_preserves_snow_added_by_a_drop_before_click_dispatch() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let other = server.create_world("drop-world".into(), Dimension::THE_NETHER.clone());
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    let (observer_client, observer, mut observed) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    for transfer in [false, true] {
        world.set_block_state(&TARGET, Block::AIR.default_state.id, BlockFlags::empty());
        world.register_block_change(TARGET, Block::AIR.default_state.id);
        world.flush_block_updates();
        while observed.try_recv().is_ok() {}
        while packets.try_recv().is_ok() {}
        server.plugin_manager.register_blocking(
            Arc::new(ReplaceOnItemSpawn {
                armed: AtomicBool::new(true),
                position: TARGET,
                block: &Block::SNOW,
                transfer: transfer.then(|| (Arc::downgrade(&player), other.clone())),
            }),
            EventPriority::Normal,
            None,
        );
        let inventory = player.inventory();
        inventory.set_selected_slot(4);
        let source = ItemStack::new(2, &Item::DIRT);
        inventory.set_slot(4, source.clone());
        inventory.set_slot(5, ItemStack::new(1, &Item::STICK));
        for (slot, request, expected, count) in [(5, 7, &Block::SNOW, 2), (4, 0, &Block::DIRT, 1)] {
            client.handle_inventory_action_with_id(
                &player,
                bedrock_click(
                    &source,
                    HandSlot::Mainhand,
                    WINDOW_ID_INVENTORY,
                    slot,
                    request,
                ),
                Some(source.uid),
            );
            if request != 0 {
                if transfer {
                    assert!(Arc::ptr_eq(&player.world(), &other));
                    assert_eq!(last_bedrock_update(&mut packets, TARGET)?, None);
                    player.living_entity.entity.world.store(world.clone());
                }
                world.flush_block_updates();
                assert_eq!(
                    last_bedrock_update(&mut observed, TARGET)?,
                    Some(BlockState::to_be_network_id(Block::SNOW.default_state.id))
                );
            }
            assert!(inventory.get_slot(5).is_empty());
            assert_eq!(world.get_block(&TARGET), expected);
            let held = inventory.held_item();
            assert_eq!(held.uid, source.uid);
            assert_eq!((held.item, held.item_count), (&Item::DIRT, count));
        }
    }
    observer_client.clear_player();
    observer_client.close().await;
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_composter_does_not_turn_extraction_into_insertion_at_dispatch() -> TestResult {
    use crate::net::java::play::use_item_on::BEFORE_BLOCK_USE;
    use pumpkin_data::block_properties::ComposterLikeProperties;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let empty = Block::COMPOSTER.default_state.id;
    let mut props = ComposterLikeProperties::from_state_id(empty);
    props.level = 8;
    world.set_block_state(
        &SUPPORT,
        props.to_state_id(&Block::COMPOSTER),
        BlockFlags::empty(),
    );
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "CompostDispatch")?;
    prepare_player(&player);
    listen_for_block_use(&player)?;
    let source = ItemStack::new(1, &Item::HAY_BLOCK);
    player.inventory().set_held_item(source.clone());
    let java = player.client.java().ok_or("missing Java client")?;
    let packet = use_item_on(SUPPORT, Hand::Right);
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::HAY_BLOCK.id));
    let replacing = world.clone();
    BEFORE_BLOCK_USE.set(Some(Box::new(move || {
        replacing.set_block_state(&SUPPORT, empty, BlockFlags::empty());
    })));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block_state_id(&SUPPORT), empty);
    let held = player.inventory().held_item();
    assert_eq!(held.uid, source.uid);
    assert!(held.are_equal(&source));
    assert_eq!(uses(), 0);
    assert!(!block_use_awarded(&player));
    java.handle_use_item_on(&player, &packet, &server)?;
    props.level = 1;
    assert_eq!(
        world.get_block_state_id(&SUPPORT),
        props.to_state_id(&Block::COMPOSTER)
    );
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(uses(), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composter_extraction_preserves_a_replacement_during_item_spawn() -> TestResult {
    use pumpkin_data::block_properties::ComposterLikeProperties;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let mut props = ComposterLikeProperties::from_state_id(Block::COMPOSTER.default_state.id);
    props.level = 8;
    let full = props.to_state_id(&Block::COMPOSTER);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "CompostBuilder")?;
    prepare_player(&player);
    let builder = crate::entity::player::simulated_player::SimulatedPlayer::new(
        player.clone(),
        Arc::downgrade(&server),
    );
    let offhand = ItemStack::new(1, &Item::STICK);
    player
        .inventory()
        .set_stack_in_hand(Hand::Left, offhand.clone());
    world.set_block_state(&SUPPORT, full, BlockFlags::empty());
    let entities = world.entities.load().len();
    assert!(
        builder
            .use_block_face(&SUPPORT, BlockDirection::Up, Hand::Left)
            .is_err()
    );
    assert_eq!(world.get_block_state_id(&SUPPORT), full);
    assert_eq!(world.entities.load().len(), entities);
    assert!(builder.held_item(Hand::Left).are_equal(&offhand));
    builder.use_block_face(&SUPPORT, BlockDirection::Up, Hand::Right)?;
    assert_eq!(
        world.get_block_state_id(&SUPPORT),
        Block::COMPOSTER.default_state.id
    );
    assert_eq!(world.entities.load().len(), entities + 1);

    let (client, observer, mut packets) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    let source = ItemStack::new(2, &Item::STICK);
    player.inventory().set_held_item(source.clone());
    let java = player.client.java().ok_or("missing Java client")?;
    listen_for_block_use(&player)?;
    let before = world.entities.load().len();
    let other = server.create_world("composter-transfer".into(), Dimension::THE_NETHER.clone());
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceOnItemSpawn {
            armed: AtomicBool::new(true),
            position: TARGET,
            block: &Block::AIR,
            transfer: Some((Arc::downgrade(&player), other.clone())),
        }),
        EventPriority::Normal,
        None,
    );
    world.set_block_state(&SUPPORT, full, BlockFlags::NOTIFY_ALL);
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert!(Arc::ptr_eq(&player.world(), &other));
    assert_eq!(world.get_block_state_id(&SUPPORT), full);
    assert_eq!(world.entities.load().len(), before);
    assert!(!block_use_awarded(&player));
    player.living_entity.entity.world.store(world.clone());
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceOnItemSpawn {
            armed: AtomicBool::new(true),
            position: SUPPORT,
            block: &Block::STONE,
            transfer: None,
        }),
        EventPriority::Normal,
        None,
    );
    for (expected, drops) in [
        (Block::STONE.default_state.id, 0),
        (Block::COMPOSTER.default_state.id, 1),
    ] {
        world.set_block_state(&SUPPORT, full, BlockFlags::NOTIFY_ALL);
        assert_eq!(world.get_block_state_id(&SUPPORT), full);
        java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
        assert_eq!(world.get_block_state_id(&SUPPORT), expected);
        assert_eq!(world.entities.load().len(), before + drops);
        world.flush_block_updates();
        assert_eq!(
            last_bedrock_update(&mut packets, SUPPORT)?,
            Some(BlockState::to_be_network_id(expected))
        );
        assert!(!block_use_awarded(&player));
        assert!(player.inventory().held_item().are_equal(&source));
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
    }
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

struct ReplaceStickOnce(AtomicBool);

impl EventRwHandler<PlayerInteractEvent> for ReplaceStickOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                event
                    .player
                    .inventory()
                    .set_stack_in_hand(event.hand, ItemStack::new(2, &Item::DIRT));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_placement_waits_for_a_new_click_after_a_listener_supplies_dirt() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "StickBuilder")?;
    prepare_player(&player);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::STICK));
    server.plugin_manager.register_blocking(
        Arc::new(ReplaceStickOnce(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    let java = player.client.java().ok_or("missing Java client")?;
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::DIRT.id));
    assert_eq!(uses(), 0);
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    let replacement = player.inventory().held_item();
    assert_eq!((replacement.item, replacement.item_count), (&Item::DIRT, 2));
    assert_eq!(world.get_block(&TARGET), &Block::AIR);
    assert_eq!(uses(), 0);
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(uses(), 1);
    server.shutdown().await;
    Ok(())
}

struct InstallComposterOnce(AtomicBool);

impl EventRwHandler<PlayerStatisticIncrementEvent> for InstallComposterOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.statistic_id == format!("Used:{}", Item::APPLE.id)
                && self.0.swap(false, Ordering::Relaxed)
            {
                event.player.world().set_block_state(
                    &SUPPORT,
                    Block::COMPOSTER.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_waits_for_a_new_click_to_use_a_composter_installed_during_statistics() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "AppleBuilder")?;
    prepare_player(&player);
    let source = ItemStack::new(2, &Item::APPLE);
    player.inventory().set_held_item(source.clone());
    server.plugin_manager.register_blocking(
        Arc::new(InstallComposterOnce(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    let java = player.client.java().ok_or("missing Java client")?;
    let packet = use_item_on(SUPPORT, Hand::Right);
    let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::APPLE.id));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(
        world.get_block_state_id(&SUPPORT),
        Block::COMPOSTER.default_state.id
    );
    assert!(player.inventory().held_item().are_equal(&source));
    assert_eq!(uses(), 1);
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block(&SUPPORT), &Block::COMPOSTER);
    assert_ne!(
        world.get_block_state_id(&SUPPORT),
        Block::COMPOSTER.default_state.id
    );
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(uses(), 2);
    server.shutdown().await;
    Ok(())
}

struct SpectateOnce(AtomicBool);

impl EventRwHandler<PlayerInteractEvent> for SpectateOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::Relaxed) {
                event.player.gamemode.store(GameMode::Spectator);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spectator_switch_during_interaction_stops_composting() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let empty = Block::COMPOSTER.default_state.id;
    world.set_block_state(&SUPPORT, empty, BlockFlags::NOTIFY_ALL);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Composter")?;
    prepare_player(&player);
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::APPLE));
    server.plugin_manager.register_blocking(
        Arc::new(SpectateOnce(AtomicBool::new(true))),
        EventPriority::Normal,
        None,
    );
    let java = player.client.java().ok_or("missing Java client")?;
    let packet = use_item_on(SUPPORT, Hand::Right);
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(player.gamemode.load(), GameMode::Spectator);
    assert_eq!(world.get_block_state_id(&SUPPORT), empty);
    assert_eq!(player.inventory().held_item().item_count, 2);
    player.gamemode.store(GameMode::Survival);
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_ne!(world.get_block_state_id(&SUPPORT), empty);
    assert_eq!(player.inventory().held_item().item_count, 1);
    let uses = |item: &Item| player.get_stat(StatisticCategory::Used, i32::from(item.id));
    assert_eq!(uses(&Item::APPLE), 1);

    // Raycast placement owns its statistic, but composting a lily pad is a separate use.
    world.set_block_state(&SUPPORT, empty, BlockFlags::NOTIFY_ALL);
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::LILY_PAD));
    assert_eq!(uses(&Item::LILY_PAD), 0);
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_ne!(world.get_block_state_id(&SUPPORT), empty);
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(uses(&Item::LILY_PAD), 1);

    world.set_block_state(&SUPPORT, empty, BlockFlags::NOTIFY_ALL);
    world.set_block_state(
        &SUPPORT.east(),
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let pot = world
        .get_block_entity(&SUPPORT.east())
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing pot")?;
    assert!(pot.is_empty());
    let listener = Arc::new(UseSecondPotOnce(AtomicBool::new(false), &Item::HAY_BLOCK));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::HAY_BLOCK));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert!(listener.0.load(Ordering::Relaxed));
    assert_ne!(world.get_block_state_id(&SUPPORT), empty);
    assert!(player.inventory().held_item().is_empty());
    assert!(pot.is_empty());
    assert_eq!(uses(&Item::HAY_BLOCK), 1);

    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::HAY_BLOCK));
    java.handle_use_item_on(&player, &use_item_on(SUPPORT.east(), Hand::Right), &server)?;
    assert_eq!(pot.get_stack(0).item_count, 1);
    assert_eq!(player.inventory().held_item().item_count, 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_pot_insertion_charges_the_hand_once_after_reconciliation() -> TestResult {
    check_public_pot_insertion(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_pot_insertion_accepts_an_independent_stack() -> TestResult {
    check_public_pot_insertion(true).await
}

async fn check_public_pot_insertion(detached: bool) -> TestResult {
    use crate::block::{BlockHitResult, registry::BlockActionResult};
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "PublicPot")?;
    prepare_player(&player);
    let mut arrows = ItemStack::new(3, &Item::ARROW);
    player.inventory().set_held_item(arrows.clone());
    let before = arrows.clone();
    if detached {
        arrows = ItemStack::new(3, &Item::ARROW);
        assert_ne!(before.uid, arrows.uid);
    }
    let insert = |stack: &mut ItemStack| {
        server.block_registry.use_with_item(
            &Block::DECORATED_POT,
            &player,
            &SUPPORT,
            &BlockHitResult {
                face: &BlockDirection::Up,
                cursor_pos: &Vector3::new(0.5, 1.0, 0.5),
            },
            stack,
            &crate::entity::hand_equipment_slot(Hand::Right),
            &server,
            &world,
        )
    };
    world.set_block_state(
        &SUPPORT,
        Block::CHEST.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let chest = world
        .get_block_entity(&SUPPORT)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing chest")?;
    assert!(matches!(insert(&mut arrows), BlockActionResult::Fail));
    assert!(chest.is_empty());
    assert_eq!(arrows.item_count, 3);
    assert!(arrows.are_equal(&player.inventory().held_item()));

    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    assert!(matches!(insert(&mut arrows), BlockActionResult::Success));
    assert_eq!(arrows.item_count, 2);
    let live = player.inventory().held_item();
    if detached {
        assert_eq!(live.uid, before.uid);
        assert!(live.are_equal(&before));
    } else {
        let remainder =
            Player::used_hand_stack(&live, &before, &arrows).ok_or("missing remainder")?;
        assert_eq!(remainder.item_count, 2);
        assert!(live.are_equal(&before));
        player.inventory().set_held_item(remainder);
        let mut stale = before;
        assert!(matches!(insert(&mut stale), BlockActionResult::Fail));
        assert_eq!(player.inventory().held_item().item_count, 2);
    }
    let pot = world
        .get_block_entity(&SUPPORT)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing pot")?;
    assert_eq!(pot.get_stack(0).item_count, 1);
    if detached {
        let mut data = NbtCompound::new();
        data.put_string("LootTable", "minecraft:pots/trial_chambers/corridor".into());
        assert_eq!(world.load_block_entity_nbt(SUPPORT, &data), Some(true));
        player.inventory().set_held_item(ItemStack::EMPTY.clone());
        server.plugin_manager.register_blocking(
            Arc::new(DuringPotLoot::ReplaceStack(player.clone())),
            EventPriority::Normal,
            None,
        );
        assert!(matches!(insert(&mut arrows), BlockActionResult::Success));
        assert_eq!(arrows.item_count, 1);
        let hand = player.inventory().held_item();
        assert_eq!((hand.item, hand.item_count), (&Item::DIRT, 2));
        let stored = world
            .get_block_entity(&SUPPORT)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing loot pot")?
            .get_stack(0);
        assert_eq!((stored.item, stored.item_count), (&Item::ARROW, 1));
    }
    server.shutdown().await;
    Ok(())
}

async fn assert_pot_correction(
    player: &Player,
    peer: tokio::io::DuplexStream,
    slot: usize,
) -> TestResult {
    let java = player.client.java().ok_or("missing Java client")?;
    java.try_send_packet(&CKeepAlive::new(73));
    let expected = player.inventory().get_slot(slot);
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut corrected = false;
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                assert_eq!(payload.get_i64_be()?, 73);
                break;
            }
            if packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION) {
                assert_eq!(usize::try_from(payload.get_var_int()?.0)?, slot);
                let stack =
                    ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                assert!(stack.0.are_equal(&expected));
                corrected = true;
            }
        }
        assert!(corrected, "missing pot correction for slot {slot}");
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await??;
    Ok(())
}

struct SwapPotInteractionOnce {
    pending: AtomicBool,
    replace_pot: bool,
}

impl EventRwHandler<PlayerInteractEvent> for SwapPotInteractionOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.pending.swap(false, Ordering::Relaxed) {
                return;
            }
            if self.replace_pot {
                let world = event.player.world();
                world.set_block_state(
                    &SUPPORT,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
                world.set_block_state(
                    &SUPPORT,
                    Block::DECORATED_POT.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            } else {
                event
                    .player
                    .inventory()
                    .set_stack_in_hand(event.hand, ItemStack::new(3, &Item::ARROW));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pot_insertion_rechecks_non_block_items_after_interaction() -> TestResult {
    check_pot_interaction(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pot_insertion_rechecks_destination_after_interaction() -> TestResult {
    check_pot_interaction(true).await
}

struct CustomPot;

impl BlockMetadata for CustomPot {
    fn ids() -> Box<[BlockId]> {
        Box::new([Block::DECORATED_POT.id])
    }
}

impl BlockBehaviour for CustomPot {
    fn use_with_item(
        &self,
        args: crate::block::UseWithItemArgs<'_>,
    ) -> crate::block::registry::BlockActionResult {
        args.item_stack.decrement(1);
        crate::block::registry::BlockActionResult::Success
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pot_insertion_defers_to_custom_behavior_after_replacement() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::block::registry::CONFIGURE_REGISTRY
        .set(Some(|registry| registry.register_override(CustomPot)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let original = world
        .get_block_entity(&SUPPORT)
        .ok_or("missing original pot")?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "CustomPot")?;
    prepare_player(&player);
    player
        .inventory()
        .set_held_item(ItemStack::new(3, &Item::ARROW));
    server.plugin_manager.register_blocking(
        Arc::new(SwapPotInteractionOnce {
            pending: AtomicBool::new(true),
            replace_pot: true,
        }),
        EventPriority::Normal,
        None,
    );
    let java = player.client.java().ok_or("missing Java client")?;
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    let replacement = world
        .get_block_entity(&SUPPORT)
        .ok_or("missing replacement pot")?;
    assert!(!Arc::ptr_eq(&original, &replacement));
    assert!(
        replacement
            .get_inventory()
            .ok_or("missing inventory")?
            .is_empty()
    );
    assert_eq!(player.inventory().held_item().item_count, 2);
    server.shutdown().await;
    Ok(())
}

async fn check_pot_interaction(replace_pot: bool) -> TestResult {
    for hand in [Hand::Right, Hand::Left] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = placement_world(&server);
        world.set_block_state(
            &SUPPORT,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let original_pot = world
            .get_block_entity(&SUPPORT)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing pot")?;
        assert!(original_pot.is_empty());
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "ArrowBuilder")?;
        prepare_player(&player);
        let original = ItemStack::new(3, &Item::ARROW);
        let inventory = player.inventory();
        inventory.set_stack_in_hand(hand, original.clone());
        server.plugin_manager.register_blocking(
            Arc::new(SwapPotInteractionOnce {
                pending: AtomicBool::new(true),
                replace_pot,
            }),
            EventPriority::Normal,
            None,
        );
        let java = player.client.java().ok_or("missing Java client")?;
        let packet = use_item_on(SUPPORT, hand);
        java.handle_use_item_on(&player, &packet, &server)?;
        let replacement = inventory.get_stack_in_hand(hand);
        let pot = world
            .get_block_entity(&SUPPORT)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing live pot")?;
        assert_eq!(!Arc::ptr_eq(&pot, &original_pot), replace_pot);
        assert_eq!(replacement.uid == original.uid, replace_pot);
        assert_eq!(replacement.item_count, 3);
        assert!(pot.is_empty());
        let slot = if hand == Hand::Right {
            0
        } else {
            PlayerInventory::OFF_HAND_SLOT
        };
        assert_pot_correction(&player, peer, slot).await?;

        java.handle_use_item_on(&player, &packet, &server)?;
        let stored = pot.get_stack(0);
        assert_eq!((stored.item, stored.item_count), (&Item::ARROW, 1));
        let current = inventory.get_stack_in_hand(hand);
        assert_eq!((current.uid, current.item_count), (replacement.uid, 2));
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pot_insertion_stays_bound_to_the_validated_destination() -> TestResult {
    use crate::net::java::play::use_item_on::BEFORE_BLOCK_USE;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let original = world
        .get_block_entity(&SUPPORT)
        .ok_or("missing original pot")?;
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "PotDispatch")?;
    prepare_player(&player);
    let arrows = ItemStack::new(3, &Item::ARROW);
    player.inventory().set_held_item(arrows.clone());
    let java = player.client.java().ok_or("missing Java client")?;
    let packet = use_item_on(SUPPORT, Hand::Right);
    let replacing = world.clone();
    BEFORE_BLOCK_USE.set(Some(Box::new(move || {
        replacing.set_block_state(
            &SUPPORT,
            Block::AIR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        replacing.set_block_state(
            &SUPPORT,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
    })));
    java.handle_use_item_on(&player, &packet, &server)?;
    let replacement = world
        .get_live_block_entity(&SUPPORT)
        .ok_or("missing replacement pot")?;
    assert!(!Arc::ptr_eq(&original, &replacement));
    let pot = replacement.get_inventory().ok_or("missing inventory")?;
    let current = player.inventory().held_item();
    assert_eq!(current.uid, arrows.uid);
    assert_eq!(current.item_count, 3);
    assert!(pot.is_empty());
    assert_pot_correction(&player, peer, 0).await?;
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(pot.get_stack(0).item_count, 1);
    assert_eq!(player.inventory().held_item().item_count, 2);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pot_insertion_rejects_a_moved_source_at_dispatch() -> TestResult {
    check_pot_source_at_dispatch(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pot_insertion_rejects_a_mode_change_at_dispatch() -> TestResult {
    check_pot_source_at_dispatch(false).await
}

fn listen_for_block_use(player: &Arc<Player>) -> TestResult {
    use crate::entity::player::advancement::{
        ActiveCriterionListener,
        predicate::{CriterionConditions, ItemUsedOnBlockPredicate},
    };
    use pumpkin_data::Advancement;

    // Use a real progress entry with an unconditional item-used-on-block listener.
    let mut advancements = player.advancements.lock().map_err(|_| "advancement lock")?;
    advancements.set_player(player);
    advancements
        .active_listeners
        .entry("minecraft:item_used_on_block")
        .or_default()
        .push(ActiveCriterionListener {
            advancement: Advancement::STORY_ROOT,
            criterion: "crafting_table",
            conditions: Arc::new(CriterionConditions::ItemUsedOnBlock(
                ItemUsedOnBlockPredicate::default(),
            )),
        });
    Ok(())
}

fn block_use_awarded(player: &Player) -> bool {
    use crate::entity::player::advancement::AdvancementProgress;
    use pumpkin_data::Advancement;
    player.advancements.lock().is_ok_and(|advancements| {
        advancements
            .progress
            .map
            .get(Advancement::STORY_ROOT)
            .is_some_and(AdvancementProgress::is_done)
    })
}

struct RefillOnAdvancement;

impl EventRwHandler<PlayerAdvancementDoneEvent> for RefillOnAdvancement {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerAdvancementDoneEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.advancement_id == pumpkin_data::Advancement::STORY_ROOT.id.to_string() {
                let world = event.player.world();
                if world.get_block(&SUPPORT) == &Block::COMPOSTER {
                    world.flush_block_updates();
                    world.set_block_state(
                        &SUPPORT,
                        Block::STONE.default_state.id,
                        BlockFlags::empty(),
                    );
                }
                let inventory = event.player.inventory();
                assert!(inventory.get_slot(0).is_empty());
                inventory.set_slot(0, ItemStack::new(2, &Item::DIRT));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_sends_the_hand_after_placement_advancement_rewards() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "RefillBuilder")?;
    prepare_player(&player);
    listen_for_block_use(&player)?;
    server.plugin_manager.register_blocking(
        Arc::new(RefillOnAdvancement),
        EventPriority::Normal,
        None,
    );
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    let original = ItemStack::new(1, &Item::DIRT);
    inventory.set_slot(0, original.clone());
    let java = player.client.java().ok_or("missing Java client")?;
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert!(block_use_awarded(&player));
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    let refill = inventory.held_item();
    assert_ne!(refill.uid, original.uid);
    assert_eq!((refill.item, refill.item_count), (&Item::DIRT, 2));
    player.process_inbound_packets();
    java.try_send_packet(&CKeepAlive::new(73));
    assert_java_slot_correction(peer, 0, Some(Block::DIRT.default_state.id)).await?;
    java.handle_use_item_on(&player, &use_item_on(TARGET, Hand::Right), &server)?;
    assert_eq!(world.get_block(&TARGET.up()), &Block::DIRT);
    assert_eq!(inventory.held_item().uid, refill.uid);
    assert_eq!(inventory.held_item().item_count, 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_composter_broadcasts_the_replacement_after_advancement_rewards() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::COMPOSTER.default_state.id,
        BlockFlags::empty(),
    );
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "CompostReward")?;
    prepare_player(&player);
    let (client, observer, mut packets) = bedrock_builder(&server, &world).await?;
    observer.get_entity().set_pos(Vector3::new(4.5, 64.0, 4.5));
    listen_for_block_use(&player)?;
    server.plugin_manager.register_blocking(
        Arc::new(RefillOnAdvancement),
        EventPriority::Normal,
        None,
    );
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_slot(0, ItemStack::new(1, &Item::HAY_BLOCK));
    let java = player.client.java().ok_or("missing Java client")?;
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert!(block_use_awarded(&player));
    assert_eq!(world.get_block(&SUPPORT), &Block::STONE);
    world.flush_block_updates();
    assert_eq!(
        last_bedrock_update(&mut packets, SUPPORT)?,
        Some(BlockState::to_be_network_id(Block::STONE.default_state.id))
    );
    let refill = inventory.held_item();
    assert_eq!((refill.item, refill.item_count), (&Item::DIRT, 2));
    java.handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert_eq!(world.get_block(&TARGET), &Block::DIRT);
    assert_eq!(inventory.held_item().uid, refill.uid);
    assert_eq!(inventory.held_item().item_count, 1);
    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

async fn check_pot_source_at_dispatch(move_stack: bool) -> TestResult {
    use crate::net::java::play::use_item_on::BEFORE_BLOCK_USE;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let pot = world
        .get_block_entity(&SUPPORT)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing pot")?;
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "PotSource")?;
    prepare_player(&player);
    let arrows = ItemStack::new(3, &Item::ARROW);
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_held_item(arrows.clone());
    if !move_stack {
        player.gamemode.store(GameMode::Creative);
    }
    let java = player.client.java().ok_or("missing Java client")?;
    let packet = use_item_on(SUPPORT, Hand::Right);
    listen_for_block_use(&player)?;
    let changing = player.clone();
    BEFORE_BLOCK_USE.set(Some(Box::new(move || {
        if move_stack {
            changing.inventory().swap_slot_with_hotbar(0);
        } else {
            changing.gamemode.store(GameMode::Survival);
        }
    })));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(player.gamemode.load(), GameMode::Survival);
    assert_eq!(inventory.get_selected_slot(), u8::from(move_stack));
    let current = inventory.held_item();
    assert_eq!(current.uid, arrows.uid);
    assert_eq!(current.item_count, 3);
    assert!(pot.is_empty());
    assert!(!block_use_awarded(&player));
    assert_pot_correction(&player, peer, 0).await?;
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(pot.get_stack(0).item_count, 1);
    assert_eq!(inventory.held_item().item_count, 2);
    assert!(block_use_awarded(&player));
    server.shutdown().await;
    Ok(())
}

enum DuringPotLoot {
    ReplaceStack(Arc<Player>),
    SwitchToSpectator(Arc<Player>),
}

impl EventRwHandler<LootGenerateEvent> for DuringPotLoot {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut LootGenerateEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.cancelled = true;
            match self {
                Self::ReplaceStack(player) => player
                    .inventory()
                    .set_held_item(ItemStack::new(2, &Item::DIRT)),
                Self::SwitchToSpectator(player) => player.gamemode.store(GameMode::Spectator),
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pot_insertion_rechecks_player_after_loot_generation() -> TestResult {
    for spectator in [true, false] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = placement_world(&server);
        world.set_block_state(
            &SUPPORT,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let mut data = NbtCompound::new();
        data.put_string("LootTable", "minecraft:pots/trial_chambers/corridor".into());
        assert_eq!(world.load_block_entity_nbt(SUPPORT, &data), Some(true));
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "LootBuilder")?;
        prepare_player(&player);
        let original = ItemStack::new(2, &Item::DIRT);
        player.inventory().set_held_item(original.clone());
        let listener = if spectator {
            DuringPotLoot::SwitchToSpectator(player.clone())
        } else {
            DuringPotLoot::ReplaceStack(player.clone())
        };
        server
            .plugin_manager
            .register_blocking(Arc::new(listener), EventPriority::Normal, None);
        let java = player.client.java().ok_or("missing Java client")?;
        let packet = use_item_on(SUPPORT, Hand::Right);
        java.handle_use_item_on(&player, &packet, &server)?;
        let current = player.inventory().held_item();
        if spectator {
            assert_eq!(player.gamemode.load(), GameMode::Spectator);
            assert_eq!(current.uid, original.uid);
        } else {
            assert_ne!(current.uid, original.uid);
        }
        assert!(current.are_equal(&original));
        let pot = world
            .get_block_entity(&SUPPORT)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing pot")?;
        assert!(pot.is_empty());
        player.gamemode.store(GameMode::Survival);
        java.handle_use_item_on(&player, &packet, &server)?;
        assert_eq!(pot.get_stack(0).item_count, 1);
        assert_eq!(player.inventory().held_item().uid, current.uid);
        assert_eq!(player.inventory().held_item().item_count, 1);
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pot_insertion_keeps_the_hand_if_removal_wins_the_slot_lock() -> TestResult {
    use crate::block::entities::decorated_pot::BEFORE_POT_SLOT_LOCK;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let place_pot = || {
        world.set_block_state(
            &SUPPORT,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world
            .get_block_entity(&SUPPORT)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing pot")
    };
    let detached = place_pot()?;
    assert!(detached.is_empty());
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "PotRemoval")?;
    prepare_player(&player);
    let original = ItemStack::new(1, &Item::ARROW);
    player.inventory().set_held_item(original.clone());
    let java = player.client.java().ok_or("missing Java client")?;
    let packet = use_item_on(SUPPORT, Hand::Right);
    let removing = world.clone();
    BEFORE_POT_SLOT_LOCK.set(Some(Box::new(move || {
        removing.set_block_state(
            &SUPPORT,
            Block::AIR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
    })));
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(world.get_block(&SUPPORT), &Block::AIR);
    assert!(world.get_live_block_entity(&SUPPORT).is_none());
    let current = player.inventory().held_item();
    assert_eq!(current.uid, original.uid);
    assert!(current.are_equal(&original));
    assert!(detached.is_empty());

    let replacement = place_pot()?;
    java.handle_use_item_on(&player, &packet, &server)?;
    assert!(player.inventory().held_item().is_empty());
    let stored = replacement.get_stack(0);
    assert_eq!((stored.item, stored.item_count), (&Item::ARROW, 1));
    server.shutdown().await;
    Ok(())
}

struct UseSecondPotOnce(AtomicBool, &'static Item);

impl EventRwHandler<PlayerStatisticIncrementEvent> for UseSecondPotOnce {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.statistic_id == format!("Used:{}", self.1.id)
                && !self.0.swap(true, Ordering::Relaxed)
            {
                let player = crate::entity::player::simulated_player::SimulatedPlayer::new(
                    event.player.clone(),
                    Arc::downgrade(server),
                );
                let _ = player.use_block_face(&SUPPORT.east(), BlockDirection::Up, Hand::Right);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pot_insertion_cannot_reuse_the_last_arrow_during_statistics() -> TestResult {
    use crate::entity::player::simulated_player::SimulatedPlayer;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    for position in [SUPPORT, SUPPORT.east()] {
        world.set_block_state(
            &position,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
    }
    let pot = |position| {
        world
            .get_block_entity(&position)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing pot")
    };
    let first = pot(SUPPORT)?;
    let second = pot(SUPPORT.east())?;
    assert!(first.is_empty() && second.is_empty());
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "PotUser")?;
    prepare_player(&player);
    let listener = Arc::new(UseSecondPotOnce(AtomicBool::new(false), &Item::ARROW));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let builder = SimulatedPlayer::new(player.clone(), Arc::downgrade(&server));
    let use_pot = |position| builder.use_block_face(&position, BlockDirection::Up, Hand::Right);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::ARROW));
    use_pot(SUPPORT)?;
    assert!(listener.0.load(Ordering::Relaxed));
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(first.get_stack(0).item_count, 1);
    assert!(second.is_empty());

    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::ARROW));
    use_pot(SUPPORT.east())?;
    assert_eq!(second.get_stack(0).item_count, 1);
    assert_eq!(player.inventory().held_item().item_count, 1);
    server.shutdown().await;
    Ok(())
}

struct EditPotSource {
    slot: usize,
    replacement: Option<ItemStack>,
    called: AtomicBool,
}

impl EventRwHandler<PlayerStatisticIncrementEvent> for EditPotSource {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.statistic_id != format!("Used:{}", Item::DIRT.id) {
                return;
            }
            assert!(!self.called.swap(true, Ordering::Relaxed));
            let inventory = event.player.inventory();
            let edited = self.replacement.clone().unwrap_or_else(|| {
                let mut stack = inventory.get_slot(self.slot);
                stack.set_custom_name("Plugin".into());
                stack
            });
            inventory.set_slot(self.slot, edited);
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_pot_insertion_charges_the_edited_stack_only() -> TestResult {
    for (hand, slot, window, index, replace) in [
        (HandSlot::Mainhand, 4, WINDOW_ID_INVENTORY, 4, false),
        (
            HandSlot::Offhand,
            PlayerInventory::OFF_HAND_SLOT,
            WINDOW_ID_OFF_HAND,
            0,
            false,
        ),
        (HandSlot::Mainhand, 4, WINDOW_ID_INVENTORY, 4, true),
    ] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = placement_world(&server);
        world.set_block_state(
            &SUPPORT,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let pot = world
            .get_block_entity(&SUPPORT)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing pot")?;
        assert!(pot.is_empty());
        let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
        let source = ItemStack::new(2, &Item::DIRT);
        let listener = Arc::new(EditPotSource {
            slot,
            replacement: replace.then(|| ItemStack::new(2, &Item::DIRT)),
            called: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        player.inventory().set_selected_slot(4);
        player.inventory().set_slot(slot, source.clone());
        while packets.try_recv().is_ok() {}
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&source, hand, window, index, 0),
            Some(source.uid),
        );
        assert!(listener.called.load(Ordering::Relaxed));
        let stored = pot.get_stack(0);
        assert_eq!((stored.item, stored.item_count), (&Item::DIRT, 1));
        let current = player.inventory().get_slot(slot);
        if let Some(replacement) = &listener.replacement {
            assert_eq!(current.uid, replacement.uid);
            assert!(current.are_equal(replacement));
        } else {
            assert_eq!(current.uid, source.uid);
            assert!(current.get_custom_name().is_some());
            assert_eq!(current.item_count, 1);
        }
        assert_bedrock_correction(&mut packets, window as u32, index, &current, None, 0)?;
        client.clear_player();
        client.close().await;
        server.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_pot_insertion_spares_an_equal_replacement() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    world.set_block_state(
        &SUPPORT,
        Block::DECORATED_POT.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "PotBuilder")?;
    prepare_player(&player);
    let source = ItemStack::new(2, &Item::DIRT);
    let replacement = ItemStack::new(2, &Item::DIRT);
    assert_ne!(source.uid, replacement.uid);
    player.inventory().set_held_item(source);
    let listener = Arc::new(EditPotSource {
        slot: 0,
        replacement: Some(replacement.clone()),
        called: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    player
        .client
        .java()
        .ok_or("missing Java client")?
        .handle_use_item_on(&player, &use_item_on(SUPPORT, Hand::Right), &server)?;
    assert!(listener.called.load(Ordering::Relaxed));
    let current = player.inventory().held_item();
    assert_eq!(current.uid, replacement.uid);
    assert!(current.are_equal(&replacement));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_placement_reconciles_its_predicted_source() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let listener = Arc::new(ReplacePlacementTarget(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    let inventory = player.inventory();
    inventory.set_selected_slot(4);
    for (hand, replace_target, legacy_request_id, stale_id) in [
        (HandSlot::Mainhand, true, 0, false),
        (HandSlot::Offhand, true, 0, false),
        (HandSlot::Mainhand, false, 0, true),
        (HandSlot::Mainhand, false, 0, false),
        (HandSlot::Mainhand, true, 7, false),
    ] {
        let (physical_slot, window, slot) = match hand {
            HandSlot::Mainhand => (4, WINDOW_ID_INVENTORY, 4),
            HandSlot::Offhand => (PlayerInventory::OFF_HAND_SLOT, WINDOW_ID_OFF_HAND, 0),
        };
        listener.0.store(replace_target, Ordering::Relaxed);
        let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::DIRT.id));
        let previous_uses = uses();
        let source = ItemStack::new(2, &Item::DIRT);
        inventory.set_slot(physical_slot, source.clone());
        world.set_block_state(&TARGET, Block::AIR.default_state.id, BlockFlags::empty());
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
        while packets.try_recv().is_ok() {}

        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&source, hand, window, slot, legacy_request_id),
            Some(if stale_id {
                ItemStack::new(2, &Item::DIRT).uid
            } else {
                source.uid
            }),
        );

        let (expected_block, expected_count) = if stale_id {
            (&Block::AIR, 2)
        } else if replace_target {
            (&Block::COBBLESTONE, 2)
        } else {
            (&Block::DIRT, 1)
        };
        assert_eq!(world.get_block(&TARGET), expected_block);
        assert_eq!(
            uses() - previous_uses,
            i32::from(!replace_target && !stale_id)
        );
        let current = inventory.get_slot(physical_slot);
        assert_eq!(current.uid, source.uid);
        assert_eq!(current.item_count, expected_count);
        assert_bedrock_correction(
            &mut packets,
            window as u32,
            slot,
            &current,
            (replace_target || stale_id).then_some(expected_block.default_state.id),
            legacy_request_id,
        )?;
        world.flush_block_updates();
        if replace_target || !stale_id {
            assert_eq!(
                last_bedrock_update(&mut packets, TARGET)?,
                Some(BlockState::to_be_network_id(
                    expected_block.default_state.id
                ))
            );
        }
        inventory.set_slot(physical_slot, ItemStack::EMPTY.clone());
    }

    client.clear_player();
    client.close().await;
    server.shutdown().await;
    Ok(())
}

fn assert_bedrock_correction(
    packets: &mut tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    expected_window: u32,
    expected_slot: u32,
    expected: &ItemStack,
    rejected_target: Option<BlockStateId>,
    legacy_request_id: i32,
) -> Result<Vec<(BlockPos, u32)>, Box<dyn std::error::Error>> {
    let mut blocks = Vec::new();
    let mut corrections = Vec::new();
    let mut legacy_response = None;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = split_raw_packet(&packet.data) else {
            continue;
        };
        let mut wire = payload.as_ref();
        if i32::from(id) == CUpdateBlock::PACKET_ID {
            let position = BlockPos::read(&mut wire)?;
            let state = VarUInt::read(&mut wire)?.0;
            let _flags = VarUInt::read(&mut wire)?;
            if VarUInt::read(&mut wire)?.0 == 0 {
                blocks.push((position, state));
            }
            continue;
        }
        if i32::from(id) == CItemStackResponse::PACKET_ID {
            assert_eq!(VarUInt::read(&mut wire)?.0, 1);
            assert_eq!(u8::read(&mut wire)?, 0);
            legacy_response = Some(VarInt::read(&mut wire)?.0);
            continue;
        }
        let item = if i32::from(id) == CInventoryContent::PACKET_ID
            && expected_window == WINDOW_ID_OFF_HAND as u32
            && VarUInt::read(&mut wire)?.0 == expected_window
        {
            assert_eq!(VarUInt::read(&mut wire)?.0, 1);
            let item = NetworkItemStackDescriptor::read(&mut wire)?;
            let container = FullContainerName::read(&mut wire)?;
            assert_eq!(container.container_name, ContainerName::Offhand);
            assert_eq!(container.dynamic_id, None);
            item
        } else if i32::from(id) == CInventorySlot::PACKET_ID
            && expected_window == WINDOW_ID_INVENTORY as u32
            && VarUInt::read(&mut wire)?.0 == expected_window
            && VarUInt::read(&mut wire)?.0 == expected_slot
        {
            let _container = Option::<FullContainerName>::read(&mut wire)?;
            let _storage = Option::<NetworkItemStackDescriptor>::read(&mut wire)?;
            NetworkItemStackDescriptor::read(&mut wire)?
        } else {
            continue;
        };
        corrections.push((item.id, item.net_id, item.stack_size));
    }
    if let Some(target) = rejected_target {
        assert!(
            blocks.ends_with(&[
                (
                    SUPPORT,
                    BlockState::to_be_network_id(Block::STONE.default_state.id)
                ),
                (TARGET, BlockState::to_be_network_id(target)),
            ]),
            "{blocks:?}"
        );
    }
    assert_eq!(
        corrections,
        [(
            NetworkItemStackDescriptor::from(expected).id,
            Some(expected.uid),
            u16::from(expected.item_count),
        )],
    );
    assert_eq!(
        legacy_response,
        (legacy_request_id != 0).then_some(legacy_request_id)
    );
    Ok(blocks)
}

async fn assert_java_slot_correction(
    peer: tokio::io::DuplexStream,
    physical_slot: usize,
    rejected_target: Option<BlockStateId>,
) -> TestResult {
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut blocks = Vec::new();
        let mut ack = None;
        let mut corrected = false;
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                assert_eq!(payload.get_i64_be()?, 73);
                break;
            }
            if packet.id == CAcknowledgeBlockChange::to_id(CURRENT_MC_VERSION) {
                ack = Some(payload.get_var_int()?.0);
            }
            if packet.id == CBlockUpdate::to_id(CURRENT_MC_VERSION) {
                blocks.push((
                    payload.get_block_pos(&CURRENT_MC_VERSION)?,
                    payload.get_var_int()?.0,
                ));
            }
            if packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION) {
                let slot = usize::try_from(payload.get_var_int()?.0)?;
                assert_eq!(slot, physical_slot);
                let stack =
                    ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                assert_eq!((stack.0.item, stack.0.item_count), (&Item::DIRT, 2));
                corrected = true;
            }
        }
        assert_eq!(ack, Some(17));
        if let Some(target) = rejected_target {
            assert!(
                blocks.ends_with(&[
                    (SUPPORT, i32::from(Block::STONE.default_state.id.as_u16())),
                    (TARGET, i32::from(target.as_u16())),
                ]),
                "{blocks:?}"
            );
        } else {
            assert!(blocks.is_empty());
        }
        assert!(
            corrected,
            "no inventory correction for slot {physical_slot}"
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await??;
    Ok(())
}
