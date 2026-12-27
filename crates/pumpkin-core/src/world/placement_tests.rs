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
        client::play::{CAcknowledgeBlockChange, CBlockUpdate, CKeepAlive, CSetContainerSlot},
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

struct SwapStackOnce(AtomicBool);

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
                    .set_held_item(ItemStack::new(2, &Item::DIRT));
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
        Arc::new(SwapStackOnce(AtomicBool::new(true))),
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
    assert_java_slot_correction(peer, 36, false).await?;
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

    for (hand, name, physical_slot, screen_slot) in [
        (Hand::Right, "MainhandBuilder", 4, 40),
        (
            Hand::Left,
            "OffhandBuilder",
            PlayerInventory::OFF_HAND_SLOT,
            45,
        ),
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
        assert_java_slot_correction(peer, screen_slot, true).await?;
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "The same Bedrock session exercises both transaction formats."
)]
async fn bedrock_placement_reconciles_its_predicted_source() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = placement_world(&server);
    let listener = Arc::new(ReplacePlacementTarget(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking(listener.clone(), EventPriority::Normal, None);
    let (client, mut packets) = BedrockClient::test_outgoing_queue(&server).await?;
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client.clone())),
        GameProfile {
            id: uuid::Uuid::new_v4(),
            name: "BedrockBuilder".into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        },
        PlayerConfig::default(),
        &world,
        GameMode::Survival,
    ));
    prepare_player(&player);
    client.set_player(player.clone());
    world.add_player(&player)?;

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
                    old_item: NetworkItemDescriptor::from(&source),
                    new_item: NetworkItemDescriptor::from(&predicted),
                }],
            )
        };
        client.handle_inventory_action_with_id(
            &player,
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
                    item_in_hand: NetworkItemDescriptor::from(&source),
                    player_position: Vector3::new(8.5, 64.0, 7.5),
                    click_position: Vector3::new(0.5, 1.0, 0.5),
                    block_runtime_id: 0u32.into(),
                    client_prediction: 1,
                    client_cooldown_state: 0,
                }),
            },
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
) -> TestResult {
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
    Ok(())
}

async fn assert_java_slot_correction(
    peer: tokio::io::DuplexStream,
    screen_slot: i16,
    expect_blocks: bool,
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
            if packet.id == CSetContainerSlot::to_id(CURRENT_MC_VERSION) {
                let window = payload.get_container_id(&CURRENT_MC_VERSION)?.0;
                let _state_id = payload.get_var_int()?;
                let slot = payload.get_i16_be()?;
                let stack =
                    ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                if window == 0 && slot == screen_slot {
                    assert_eq!((stack.0.item, stack.0.item_count), (&Item::DIRT, 2));
                    corrected = true;
                }
            }
        }
        assert_eq!(ack, Some(17));
        if expect_blocks {
            assert!(
                blocks.ends_with(&[
                    (SUPPORT, i32::from(Block::STONE.default_state.id.as_u16())),
                    (
                        TARGET,
                        i32::from(Block::COBBLESTONE.default_state.id.as_u16())
                    ),
                ]),
                "{blocks:?}"
            );
        } else {
            assert!(blocks.is_empty());
        }
        assert!(
            corrected,
            "no inventory correction for screen slot {screen_slot}"
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await??;
    Ok(())
}
