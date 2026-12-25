use std::sync::{Arc, Mutex, PoisonError, atomic::AtomicBool, atomic::Ordering};

use super::World;
pub(super) use super::vehicle_tests::{
    BedrockQueue, CENTER, TestResult, bedrock_rider as bedrock_player, java_rider as java_player,
    vehicle_world as inventory_world,
};
use crate::{
    entity::{Entity, EntityBase, player::Player},
    plugin::{BoxFuture, EventPriority, EventRwHandler},
    server::Server,
};
use pumpkin_data::{entity::EntityType, item::Item, item_stack::ItemStack};

fn player_inventory_click(
    slot: i16,
    mode: pumpkin_protocol::java::server::play::SlotActionType,
) -> pumpkin_protocol::java::server::play::SClickSlot {
    pumpkin_protocol::java::server::play::SClickSlot {
        sync_id: 0.into(),
        revision: 0.into(),
        slot,
        button: 0,
        mode,
        length_of_array: 0.into(),
        array_of_changed_slots: Vec::new(),
        carried_item: pumpkin_protocol::codec::item_stack_seralizer::OptionalItemStackHash(None),
    }
}
type StackResponseSlots = Vec<(
    pumpkin_protocol::bedrock::network_item::ContainerName,
    (u8, u8, u8, Option<i32>),
)>;

fn read_single_stack_response(
    packets: &mut BedrockQueue,
    request_id: i32,
    result: u8,
) -> Result<StackResponseSlots, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        Packet, bedrock::client::item_stack_response::CItemStackResponse, codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let payload = std::iter::from_fn(|| packets.try_recv().ok())
        .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
        .find_map(|(id, payload)| {
            (i32::from(id) == CItemStackResponse::PACKET_ID).then_some(payload)
        })
        .ok_or("Item stack acknowledgement")?;
    let mut wire = payload.as_ref();
    assert_eq!(VarUInt::read(&mut wire)?.0, 1);
    let slots = read_stack_response_entry(&mut wire, request_id, result)?;
    assert!(wire.is_empty());
    Ok(slots)
}

fn read_stack_response_entry(
    wire: &mut &[u8],
    request_id: i32,
    result: u8,
) -> Result<StackResponseSlots, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        bedrock::network_item::FullContainerName,
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketRead,
    };

    assert_eq!(u8::read(wire)?, result, "Request {request_id}");
    assert_eq!(VarInt::read(wire)?.0, request_id);
    let mut slots = Vec::new();
    let has_containers = bool::read(wire)?;
    if result != 0 {
        assert!(
            !has_containers,
            "Failed request {request_id} carried container data"
        );
    }
    if !has_containers {
        return Ok(slots);
    }
    for _ in 0..VarUInt::read(wire)?.0 {
        let container = FullContainerName::read(wire)?;
        for _ in 0..VarUInt::read(wire)?.0 {
            let [requested, slot, amount] = <[u8; 3]>::read(wire)?;
            let stack_id = if bool::read(wire)? {
                Some(VarInt::read(wire)?.0)
            } else {
                None
            };
            String::read(wire)?;
            if bool::read(wire)? {
                String::read(wire)?;
            }
            VarInt::read(wire)?;
            slots.push((
                container.container_name,
                (requested, slot, amount, stack_id),
            ));
        }
    }
    Ok(slots)
}

fn open_boat_cargo(
    world: &Arc<World>,
    player: &Arc<Player>,
) -> TestResult<Arc<crate::entity::vehicle::boat::BoatEntity>> {
    use crate::entity::vehicle::boat::BoatEntity;

    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    player.get_entity().set_pos(CENTER);
    player.get_entity().set_sneaking(true);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    boat.get_container_inventory()
        .ok_or("missing chest")?
        .set_stack(0, ItemStack::new(2, &Item::DIAMOND));
    assert!(boat.interact(player, &mut ItemStack::EMPTY.clone()));
    assert_ne!(
        player
            .screen_owner()
            .handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sync_id(),
        0
    );
    Ok(boat)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_delayed_boat_click_cannot_take_cargo_before_the_next_tick() -> TestResult {
    use pumpkin_protocol::java::server::play::SlotActionType;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_player(&server, &world, "BoatClick")?;
    let boat = open_boat_cargo(&world, &player)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = player.screen_owner().handler;
    let (sync_id, cursor) = {
        let handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        (
            handler.sync_id(),
            handler.get_behaviour().cursor_stack.clone(),
        )
    };
    let mut click = player_inventory_click(0, SlotActionType::Pickup);
    click.sync_id = i32::from(sync_id).into();
    boat.get_entity().set_pos(CENTER.add_raw(12.0, 0.0, 0.0));
    player.on_slot_click(click, &server);
    assert_eq!(cargo.get_stack(0).item_count, 2);
    assert!(
        cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );
    assert!(player.is_active_screen(&screen));
    player.tick(&server);
    assert!(!player.is_active_screen(&screen));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_cargo_rejects_spectator_and_out_of_range_requests() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_content::CInventoryContent,
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::{
                item_stack_request::{
                    ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo,
                    SItemStackRequest,
                },
                player_auth_input::InputData,
            },
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    use pumpkin_util::GameMode;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "BoatClick").await?;
    let client = player.client.bedrock().ok_or("missing client")?;
    let boat = open_boat_cargo(&world, &player)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = player.screen_owner().handler;
    let (sync_id, cursor) = {
        let handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        (
            handler.sync_id(),
            handler.get_behaviour().cursor_stack.clone(),
        )
    };
    let slot = |container_name, stack_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name,
            dynamic_id: None,
        },
        slot_id: 0,
        stack_id,
    };
    assert!(player.set_gamemode(GameMode::Spectator));
    for (id, embedded) in [(-27, false), (-29, true), (-31, false)] {
        if id == -31 {
            assert!(player.set_gamemode(GameMode::Survival));
            boat.get_entity().set_pos(CENTER.add_raw(12.0, 0.0, 0.0));
        }
        assert!(player.is_active_screen(&screen));
        while packets.try_recv().is_ok() {}
        let request = ItemStackRequest {
            request_id: id.into(),
            actions: vec![ItemStackRequestAction::Take {
                count: 1,
                source: slot(ContainerName::LevelEntity, cargo.get_stack(0).uid.get()),
                destination: slot(ContainerName::Cursor, 0),
            }],
            filter_strings: Vec::new(),
            filter_cause: 0,
        };
        if embedded {
            let mut input = super::vehicle_tests::bedrock_input_at(CENTER.to_f32_lossy());
            input
                .input_data
                .set(InputData::PerformItemStackRequest as usize, true);
            input.item_stack_request = Some(request);
            client.handle_player_auth_input(&player, input, &server);
        } else {
            client.handle_item_stack_request(
                &player,
                SItemStackRequest {
                    requests: vec![request],
                },
            );
        }
        assert_eq!(cargo.get_stack(0).item_count, 2);
        assert!(
            cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        assert!(read_single_stack_response(&mut packets, id, 1)?.is_empty());
        let mut refreshed = false;
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CInventoryContent::PACKET_ID
            {
                let mut data = payload.as_ref();
                if VarUInt::read(&mut data)?.0 == u32::from(sync_id) {
                    assert_eq!(VarUInt::read(&mut data)?.0, 27);
                    assert_eq!(NetworkItemStackDescriptor::read(&mut data)?.stack_size, 2);
                    refreshed = true;
                }
            }
        }
        assert!(refreshed);
    }
    player.tick(&server);
    assert!(!player.is_active_screen(&screen));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_boat_transfers_conserve_cargo_across_two_viewers() -> TestResult {
    use pumpkin_inventory::Inventory;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (a, _wire_a) = java_player(&server, &world, "BoatA")?;
    let (b, _wire_b) = java_player(&server, &world, "BoatB")?;
    let boat = open_boat_cargo(&world, &a)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    b.get_entity().set_pos(CENTER);
    b.get_entity().set_sneaking(true);
    b.screen_handler_sync_handler.store_player(b.clone());
    assert!(boat.interact(&b, &mut ItemStack::EMPTY.clone()));
    let screen = a.screen_owner().handler;
    let remaining = {
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let last = handler.get_behaviour().slots.len() - 1;
        let destination = handler.get_behaviour().slots[last].clone();
        let other = b.clone();
        handler.get_behaviour_mut().slots[last] = Arc::new(ChangeAfterInsertCheck(
            destination,
            Box::new(move || {
                let second = other.screen_owner().handler;
                let mut menu = second.lock().unwrap_or_else(PoisonError::into_inner);
                menu.quick_move(other.as_ref(), 0);
            }),
        ));
        handler.quick_move(a.as_ref(), 0);
        cargo.get_stack(0)
    };
    assert!(remaining.is_empty());
    assert_eq!(b.inventory().count(&Item::DIAMOND), 2);
    assert_eq!(a.inventory().count(&Item::DIAMOND), 0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mount_hotbar_swap_refused_after_health_reaches_zero() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, horse::HorseEntity};
    use pumpkin_inventory::Inventory;
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "Swap")?;
    viewer.get_entity().set_pos(CENTER);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    assert!(world.spawn_entity(horse.clone()));
    horse.open_custom_inventory_screen(&viewer);
    let screen = viewer.screen_owner().handler;
    let equipped = {
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(handler.can_use(viewer.as_ref()));
        viewer
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::SADDLE));
        let slot = handler.get_behaviour().slots[0].clone();
        handler.get_behaviour_mut().slots[0] = Arc::new(ChangeAfterInsertCheck(
            slot,
            Box::new(move || {
                horse.mob_entity.living_entity.set_health(0.0);
            }),
        ));
        handler.on_slot_click(0, 0, SlotActionType::Swap, viewer.as_ref());
        handler.get_behaviour().slots[0].get_stack()
    };
    assert_eq!(viewer.inventory().get_stack(0).item, &Item::SADDLE);
    assert!(equipped.is_empty());
    world.level.shutdown().await;
    Ok(())
}

fn cargo_request_slot(
    name: pumpkin_protocol::bedrock::network_item::ContainerName,
    stack: &ItemStack,
) -> pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo {
    use pumpkin_protocol::bedrock::{
        network_item::FullContainerName, server::item_stack_request::ItemStackRequestSlotInfo,
    };
    ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name: name,
            dynamic_id: None,
        },
        slot_id: 0,
        stack_id: if stack.is_empty() { 0 } else { stack.uid.get() },
    }
}

fn send_cargo_action(
    player: &Arc<Player>,
    packets: &mut BedrockQueue,
    request_id: i32,
    action: pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
    expected_result: u8,
) -> TestResult {
    use pumpkin_protocol::bedrock::server::item_stack_request::{
        ItemStackRequest, SItemStackRequest,
    };
    player
        .client
        .bedrock()
        .ok_or("missing client")?
        .handle_item_stack_request(
            player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: request_id.into(),
                    actions: vec![action],
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );
    read_single_stack_response(packets, request_id, expected_result)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_place_respects_capacity_and_keeps_both_stacks() -> TestResult {
    use pumpkin_protocol::bedrock::{
        network_item::ContainerName, server::item_stack_request::ItemStackRequestAction as Action,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "BoatPlace").await?;
    let boat = open_boat_cargo(&world, &player)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let inventory = player.inventory();
    inventory.set_slot(0, ItemStack::new(63, &Item::DIAMOND));
    let take = |count| Action::Take {
        count,
        source: cargo_request_slot(ContainerName::LevelEntity, &cargo.get_stack(0)),
        destination: cargo_request_slot(ContainerName::HotBar, &inventory.get_slot(0)),
    };
    send_cargo_action(&player, &mut packets, -7, take(2), 1)?;
    assert_eq!(cargo.get_stack(0).item_count, 2);
    assert_eq!(inventory.get_slot(0).item_count, 63);
    send_cargo_action(&player, &mut packets, -9, take(1), 0)?;
    assert_eq!(cargo.get_stack(0).item_count, 1);
    assert_eq!(inventory.get_slot(0).item_count, 64);
    send_cargo_action(
        &player,
        &mut packets,
        -11,
        Action::Place {
            count: 1,
            source: cargo_request_slot(ContainerName::HotBar, &inventory.get_slot(0)),
            destination: cargo_request_slot(ContainerName::LevelEntity, &cargo.get_stack(0)),
        },
        0,
    )?;
    assert_eq!(cargo.get_stack(0).item_count, 2);
    assert_eq!(inventory.get_slot(0).item_count, 63);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_mount_swap_checks_equipment_before_spending_the_hotbar() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, horse::HorseEntity};
    use pumpkin_protocol::bedrock::{
        network_item::ContainerName, server::item_stack_request::ItemStackRequestAction as Action,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "HorseSwap").await?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    assert!(world.spawn_entity(horse.clone()));
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    horse.open_custom_inventory_screen(&player);
    let saddle = player
        .screen_owner()
        .handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour()
        .slots[0]
        .clone();
    assert!(saddle.get_stack().is_empty());
    let inventory = player.inventory();
    let swap = || Action::Swap {
        slot1: cargo_request_slot(ContainerName::HotBar, &inventory.get_slot(0)),
        slot2: cargo_request_slot(ContainerName::HorseEquip, &saddle.get_stack()),
    };
    inventory.set_slot(0, ItemStack::new(1, &Item::DIAMOND));
    send_cargo_action(&player, &mut packets, -7, swap(), 1)?;
    assert!(saddle.get_stack().is_empty());
    assert_eq!(inventory.get_slot(0).item, &Item::DIAMOND);
    inventory.set_slot(0, ItemStack::new(1, &Item::SADDLE));
    send_cargo_action(&player, &mut packets, -9, swap(), 0)?;
    assert_eq!(saddle.get_stack().item, &Item::SADDLE);
    assert!(inventory.get_slot(0).is_empty());
    world.level.shutdown().await;
    Ok(())
}

// Force a writer to run after eligibility but before the actual slot write.
struct ChangeAfterInsertCheck(
    Arc<dyn pumpkin_inventory::slot::Slot>,
    Box<dyn Fn() + Send + Sync>,
);

impl pumpkin_inventory::slot::Slot for ChangeAfterInsertCheck {
    fn get_inventory(&self) -> Arc<dyn pumpkin_inventory::Inventory> {
        self.0.get_inventory()
    }
    fn get_index(&self) -> usize {
        self.0.get_index()
    }
    fn set_id(&self, id: usize) {
        self.0.set_id(id);
    }
    fn mark_dirty(&self) {
        self.0.mark_dirty();
    }
    fn can_insert(&self, stack: &ItemStack) -> bool {
        let eligible = self.0.can_insert(stack);
        (self.1)();
        eligible
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_cursor_and_drag_preserve_a_competing_deposit() -> TestResult {
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatDrag")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    let cursor = {
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = handler.get_behaviour().slots[0].clone();
        let other = slot.clone();
        handler.get_behaviour_mut().slots[0] = Arc::new(ChangeAfterInsertCheck(
            slot,
            Box::new(move || {
                other.set_stack(ItemStack::new(1, &Item::EMERALD));
            }),
        ));
        let cursor = handler.get_behaviour().cursor_stack.clone();
        *cursor.lock().unwrap_or_else(PoisonError::into_inner) =
            ItemStack::new(2, &Item::GOLD_INGOT);
        handler.on_slot_click(0, 0, SlotActionType::Pickup, viewer.as_ref());
        assert_eq!(cargo.get_stack(0).item, &Item::EMERALD);
        assert_eq!(
            cursor.lock().unwrap_or_else(PoisonError::into_inner).item,
            &Item::GOLD_INGOT
        );
        cargo.set_stack(0, ItemStack::EMPTY.clone());
        handler.get_behaviour_mut().drag_slots = vec![0, 1];
        handler.on_slot_click(-999, 2, SlotActionType::QuickCraft, viewer.as_ref());
        cursor
    };
    assert_eq!(cargo.get_stack(0).item, &Item::EMERALD);
    assert_eq!(cargo.get_stack(1).item_count, 1);
    assert_eq!(
        cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .item_count,
        1
    );
    world.level.shutdown().await;
    Ok(())
}

// Simulate another viewer replacing cargo after the menu reads its snapshot.
struct ReplaceReadCargo {
    slot: Arc<dyn pumpkin_inventory::slot::Slot>,
    replacement: Mutex<Option<ItemStack>>,
}

impl pumpkin_inventory::slot::Slot for ReplaceReadCargo {
    fn get_inventory(&self) -> Arc<dyn pumpkin_inventory::Inventory> {
        self.slot.get_inventory()
    }
    fn get_index(&self) -> usize {
        self.slot.get_index()
    }
    fn set_id(&self, id: usize) {
        self.slot.set_id(id);
    }
    fn mark_dirty(&self) {
        self.slot.mark_dirty();
    }
    fn get_stack(&self) -> ItemStack {
        let stack = self.slot.get_stack();
        if let Some(other) = self
            .replacement
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            self.slot.set_stack(other);
        }
        stack
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_pickup_cannot_spend_a_replaced_stack() -> TestResult {
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatClick")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    for (before, carried, replacement) in [
        (2, 10, ItemStack::EMPTY.clone()),
        (0, 10, ItemStack::new(1, &Item::DIAMOND)),
        (2, 0, ItemStack::new(1, &Item::GOLD_INGOT)),
    ] {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = menu.get_behaviour().slots[0].clone();
        let cursor = menu.get_behaviour().cursor_stack.clone();
        let stack = |count| {
            if count == 0 {
                ItemStack::EMPTY.clone()
            } else {
                ItemStack::new(count, &Item::DIAMOND)
            }
        };
        cargo.set_stack(0, stack(before));
        *cursor.lock().unwrap_or_else(PoisonError::into_inner) = stack(carried);
        menu.get_behaviour_mut().slots[0] = Arc::new(ReplaceReadCargo {
            slot: slot.clone(),
            replacement: Mutex::new(Some(replacement.clone())),
        });
        menu.on_slot_click(0, 0, SlotActionType::Pickup, viewer.as_ref());
        menu.get_behaviour_mut().slots[0] = slot;
        assert!(cargo.get_stack(0).are_equal(&replacement));
        assert!(
            cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .are_equal(&stack(carried))
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_bundle_selection_and_extraction_follow_the_original_bundle() -> TestResult {
    use pumpkin_data::data_component_impl::BundleContentsImpl;
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatBundle")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    let mut bundle = ItemStack::new(1, &Item::BUNDLE);
    let mut contents = BundleContentsImpl::EMPTY;
    assert!(contents.try_insert(&mut ItemStack::new(2, &Item::DIAMOND)));
    assert!(contents.try_insert(&mut ItemStack::new(1, &Item::EMERALD)));
    bundle.set_data_component(contents);
    let selected = |stack: &ItemStack| {
        stack
            .get_data_component::<BundleContentsImpl>()
            .map(|contents| contents.selected_item)
    };
    for select in [true, false] {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = menu.get_behaviour().slots[0].clone();
        cargo.set_stack(0, bundle.clone());
        let replacement = bundle.copy_with_count(1);
        menu.get_behaviour_mut().slots[0] = Arc::new(ReplaceReadCargo {
            slot: slot.clone(),
            replacement: Mutex::new(Some(replacement.clone())),
        });
        if select {
            menu.set_selected_bundle_item_index(0, 1);
        } else {
            menu.on_slot_click(0, 1, SlotActionType::Pickup, viewer.as_ref());
        }
        menu.get_behaviour_mut().slots[0] = slot;
        assert_eq!(cargo.get_stack(0).uid, replacement.uid);
        assert!(cargo.get_stack(0).are_equal(&replacement));
        assert_eq!(
            selected(&cargo.get_stack(0)),
            Some(BundleContentsImpl::NO_SELECTED_ITEM_INDEX)
        );
        assert!(
            menu.get_behaviour()
                .cursor_stack
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }
    let extracted = {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        menu.set_selected_bundle_item_index(0, 1);
        assert_eq!(selected(&cargo.get_stack(0)), Some(1));
        menu.on_slot_click(0, 1, SlotActionType::Pickup, viewer.as_ref());
        menu.get_behaviour().cursor_stack.clone()
    };
    let extracted = extracted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(extracted.item_count, 2);
    assert_eq!(extracted.item, &Item::DIAMOND);
    assert_eq!(
        selected(&cargo.get_stack(0)),
        Some(BundleContentsImpl::NO_SELECTED_ITEM_INDEX)
    );
    // The left-click override clears selection before the ordinary pickup.
    let picked_up = {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let cursor = menu.get_behaviour().cursor_stack.clone();
        *cursor.lock().unwrap_or_else(PoisonError::into_inner) = ItemStack::EMPTY.clone();
        menu.set_selected_bundle_item_index(0, 0);
        assert_eq!(selected(&cargo.get_stack(0)), Some(0));
        menu.on_slot_click(0, 0, SlotActionType::Pickup, viewer.as_ref());
        cursor
    };
    assert!(cargo.get_stack(0).is_empty());
    assert_eq!(
        selected(&picked_up.lock().unwrap_or_else(PoisonError::into_inner)),
        Some(BundleContentsImpl::NO_SELECTED_ITEM_INDEX)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hopper_cart_destruction_releases_source_before_cargo_callbacks() -> TestResult {
    use crate::entity::{
        RemovalReason,
        item::ItemEntity,
        vehicle::minecart::{AbstractMinecart, MinecartType},
    };
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use pumpkin_inventory::Inventory;

    struct InspectSource(Arc<ItemEntity>, AtomicBool);
    impl EventRwHandler<EntitySpawnEvent> for InspectSource {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::ITEM.id.to_string() {
                    self.1.store(
                        self.0
                            .get_item_stack()
                            .try_lock()
                            .is_ok_and(|stack| stack.is_empty()),
                        Ordering::Relaxed,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let cart = AbstractMinecart::new(world.clone(), CENTER, MinecartType::Hopper);
    let inventory = cart.container().ok_or("missing hopper")?.clone();
    let source = Arc::new(ItemEntity::new(
        Entity::new(world.clone(), CENTER, &EntityType::ITEM),
        ItemStack::new(3, &Item::DIAMOND),
    ));
    assert!(world.spawn_entity(source.clone()));
    let area = cart.get_entity().bounding_box.load().expand(2.0, 2.0, 2.0);
    let observer = Arc::new(InspectSource(source.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(observer.clone(), EventPriority::Normal, None);
    // ItemEntity holds the source mutex until the insertion returns.
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let pickup = tokio::task::spawn_blocking(move || {
        let Some(transfer) = inventory.begin_transfer() else {
            return false;
        };
        transfer.claim(&cart.get_entity().world.load(), CENTER);
        source.insert_into(|stack| {
            assert!(inventory.update_stack(0, &mut |slot| {
                inventory.drop_on_removal(cart.get_entity(), RemovalReason::Killed);
                *slot = stack.clone();
                true
            }));
            let _ = entered.send(());
            assert!(
                wait.recv_timeout(std::time::Duration::from_secs(30))
                    .is_ok()
            );
            ItemStack::EMPTY.clone()
        })
    });
    paused.await?;
    let save = world.save().await;
    resume.send(())?;
    assert!(pickup.await?);
    assert!(save.is_err());

    world.flush_vehicle_drops();
    assert!(observer.1.load(Ordering::Relaxed));
    let items = world.get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM);
    assert_eq!(items.len(), 1);
    let drop = items[0]
        .cast_any()
        .downcast_ref::<ItemEntity>()
        .ok_or("missing cargo")?
        .get_item_stack()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(drop.item, &Item::DIAMOND);
    assert_eq!(drop.item_count, 3);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn java_boat_close_survives_its_own_screen_change() -> TestResult {
    use crate::plugin::server::packet::PacketSentEvent;
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CCloseContainer, CKeepAlive},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };
    struct Observe;
    impl EventRwHandler<PacketSentEvent> for Observe {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, wire) = java_player(&server, &world, "BoatClose")?;
    let client = viewer.client.java().ok_or("Java viewer")?;
    client.player.store(Arc::new(Some(viewer.clone())));
    let _boat = open_boat_cargo(&world, &viewer)?;
    let owner = viewer.screen_owner();
    let id = owner
        .handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .sync_id();
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(Arc::new(Observe), EventPriority::Normal, None);
    // The single-threaded writer runs only after the close replaces the menu.
    viewer.close_handled_screen();
    assert!(!viewer.is_active_screen(&owner.handler));
    super::vehicle_tests::java_writer_fence(client).await?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(wire));
    let mut closes = Vec::new();
    loop {
        let packet = decoder.get_raw_packet().await?;
        if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
            break;
        }
        if packet.id == CCloseContainer::to_id(CURRENT_MC_VERSION) {
            let close = CCloseContainer::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION)?;
            closes.push(close.sync_id.0);
        }
    }
    assert_eq!(closes, [i32::from(id)]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_shift_click_stops_at_an_identical_replacement() -> TestResult {
    use pumpkin_inventory::Inventory;
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatShift")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    let replacement = ItemStack::new(1, &Item::DIAMOND);
    let remaining = {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let last = menu.get_behaviour().slots.len() - 1;
        menu.get_behaviour().slots[last].set_stack(ItemStack::new(63, &Item::DIAMOND));
        let next = menu.get_behaviour().slots[last - 1].clone();
        let other = cargo.clone();
        let competing = replacement.clone();
        menu.get_behaviour_mut().slots[last - 1] = Arc::new(ChangeAfterInsertCheck(
            next,
            Box::new(move || other.set_stack(0, competing.clone())),
        ));
        menu.on_slot_click(0, 0, SlotActionType::QuickMove, viewer.as_ref());
        cargo.get_stack(0)
    };
    assert_eq!(remaining.uid, replacement.uid);
    assert_eq!(viewer.inventory().count(&Item::DIAMOND), 64);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_rejected_bundle_deposit_keeps_order_and_selection() -> TestResult {
    use pumpkin_data::data_component_impl::BundleContentsImpl;
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatReject")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    let mut bundle = ItemStack::new(1, &Item::BUNDLE);
    let mut contents = BundleContentsImpl::EMPTY;
    assert!(contents.try_insert(&mut ItemStack::new(2, &Item::DIAMOND)));
    assert!(contents.try_insert(&mut ItemStack::new(1, &Item::EMERALD)));
    contents.toggle_selected_item(1);
    bundle.set_data_component(contents);
    let held = {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = menu.get_behaviour().slots[1].clone();
        menu.get_behaviour_mut().slots[1] = Arc::new(ReplaceReadCargo {
            slot,
            replacement: Mutex::new(Some(ItemStack::new(1, &Item::GOLD_INGOT))),
        });
        let cursor = menu.get_behaviour().cursor_stack.clone();
        *cursor.lock().unwrap_or_else(PoisonError::into_inner) = bundle.clone();
        menu.on_slot_click(1, 1, SlotActionType::Pickup, viewer.as_ref());
        cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    };
    assert!(held.are_equal(&bundle));
    assert_eq!(
        held.get_data_component::<BundleContentsImpl>()
            .ok_or("missing bundle")?
            .selected_item,
        1
    );
    assert_eq!(cargo.get_stack(1).item, &Item::GOLD_INGOT);
    world.level.shutdown().await;
    Ok(())
}

#[test]
fn mount_equipment_clear_only_removes_the_expected_stack() {
    use pumpkin_data::data_component_impl::EquipmentSlot;
    use pumpkin_inventory::{
        SimpleInventory,
        slot::{ArmorSlot, Slot},
    };
    let slot = ArmorSlot::new(Arc::new(SimpleInventory::new(1)), 0, EquipmentSlot::SADDLE);
    let saddle = ItemStack::new(1, &Item::SADDLE);
    slot.set_stack(saddle.clone());
    slot.set_stack_prev(ItemStack::EMPTY.clone(), saddle.clone());
    assert!(slot.get_stack().is_empty());

    let replacement = ItemStack::new(1, &Item::SADDLE);
    slot.set_stack(replacement.clone());
    slot.set_stack_prev(ItemStack::EMPTY.clone(), saddle);
    assert_eq!(slot.get_stack().uid, replacement.uid);
}
