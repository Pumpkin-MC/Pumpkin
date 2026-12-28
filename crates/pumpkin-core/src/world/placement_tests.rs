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
    packet::CURRENT_MC_VERSION,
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
        network_item::{FullContainerName, NetworkItemDescriptor, NetworkItemStackDescriptor},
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
use crate::block::{BlockPlaceContext, placement::PlacementSource};
use crate::plugin::api::events::player::player_interact_event::PlayerInteractEvent;
use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;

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
            Some(&hand),
        );

        assert!(matches!(placement, Ok(None)), "{clicked:?}: {placement:?}");
        assert_eq!(world.get_block_state_id(&TARGET), updated);
        let current = inventory.get_slot(0);
        assert_eq!(current.uid, source.uid);
        assert_eq!(current.item_count, 2);
    }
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

struct ReplacePlacementTarget(AtomicBool);

impl EventRwHandler<BlockPlaceEvent> for ReplacePlacementTarget {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockPlaceEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.load(Ordering::Relaxed) {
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

struct EditOnPass;

impl crate::item::ItemMetadata for EditOnPass {
    fn ids() -> Box<[u16]> {
        Box::new([Item::ARROW.id, Item::DIRT.id])
    }
}

impl crate::item::ItemBehaviour for EditOnPass {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn use_on_block(
        &self,
        stack: &mut ItemStack,
        _: &Player,
        _: BlockPos,
        _: BlockDirection,
        _: Vector3<f32>,
        _: &Block,
        _: &Server,
    ) -> crate::block::registry::BlockActionResult {
        stack.set_custom_name("Edited".into());
        crate::block::registry::BlockActionResult::Pass
    }
}

#[tokio::test]
async fn bedrock_pass_keeps_inventory_edits_without_placing_an_edited_block() -> TestResult {
    let folder = tempfile::tempdir()?;
    crate::item::items::CONFIGURE_REGISTRY.set(Some(|registry| registry.register(EditOnPass)));
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let (client, player, mut packets) = bedrock_builder(&server, &world).await?;
    player.inventory().set_selected_slot(4);
    for item in [&Item::DIRT, &Item::ARROW] {
        let source = ItemStack::new(2, item);
        player.inventory().set_held_item(source.clone());
        while packets.try_recv().is_ok() {}
        client.handle_inventory_action_with_id(
            &player,
            bedrock_click(&source, HandSlot::Mainhand, WINDOW_ID_INVENTORY, 4, 0),
            Some(source.uid),
        );
        let mut expected = source;
        if item == &Item::ARROW {
            expected.set_custom_name("Edited".into());
        }
        assert!(player.inventory().held_item().are_equal(&expected));
        assert_eq!(world.get_block(&TARGET), &Block::AIR);
        assert_bedrock_correction(
            &mut packets,
            WINDOW_ID_INVENTORY as u32,
            4,
            &expected,
            Some(Block::AIR.default_state.id),
            0,
        )?;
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

async fn check_pot_source_at_dispatch(move_stack: bool) -> TestResult {
    use crate::entity::player::advancement::AdvancementProgress;
    use crate::net::java::play::use_item_on::BEFORE_BLOCK_USE;
    use pumpkin_data::Advancement;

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
    let awarded = || {
        player.advancements.lock().is_ok_and(|advancements| {
            advancements
                .progress
                .map
                .get(Advancement::STORY_ROOT)
                .is_some_and(AdvancementProgress::is_done)
        })
    };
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
    assert!(!awarded());
    assert_pot_correction(&player, peer, 0).await?;
    java.handle_use_item_on(&player, &packet, &server)?;
    assert_eq!(pot.get_stack(0).item_count, 1);
    assert_eq!(inventory.held_item().item_count, 2);
    assert!(awarded());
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

struct UseSecondPotOnce(AtomicBool);

impl EventRwHandler<PlayerStatisticIncrementEvent> for UseSecondPotOnce {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.statistic_id == format!("Used:{}", Item::ARROW.id)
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
    let listener = Arc::new(UseSecondPotOnce(AtomicBool::new(false)));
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
    for (hand, physical_slot, window, slot, replace_target, legacy_request_id, stale_id) in [
        (
            HandSlot::Mainhand,
            4,
            WINDOW_ID_INVENTORY,
            4,
            true,
            0,
            false,
        ),
        (
            HandSlot::Offhand,
            PlayerInventory::OFF_HAND_SLOT,
            WINDOW_ID_OFF_HAND,
            0,
            true,
            0,
            false,
        ),
        (
            HandSlot::Mainhand,
            4,
            WINDOW_ID_INVENTORY,
            4,
            false,
            0,
            true,
        ),
        (
            HandSlot::Mainhand,
            4,
            WINDOW_ID_INVENTORY,
            4,
            false,
            0,
            false,
        ),
        (
            HandSlot::Mainhand,
            4,
            WINDOW_ID_INVENTORY,
            4,
            true,
            7,
            false,
        ),
    ] {
        listener.0.store(replace_target, Ordering::Relaxed);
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
            NetworkItemStackDescriptor::read(&mut wire)?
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
