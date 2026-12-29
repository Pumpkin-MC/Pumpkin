#[allow(clippy::wildcard_imports)]
use super::*;
use crate::plugin::api::events::inventory::{
    InventoryChangeCause, InventoryContentsChangeEvent, prepare_item_craft::PrepareItemCraftEvent,
    prepare_smithing::PrepareSmithingEvent,
};
use crate::plugin::api::gui::{PluginScreenHandler, plugin_gui_id, slot_binding};
use crate::plugin::player::inventory_interact::{
    InventoryAction, InventoryClickEvent, InventoryTarget,
};
use pumpkin_data::screen::WindowType;
use pumpkin_inventory::crafting::crafting_screen_handler::ResultSlot;
use pumpkin_inventory::mount_screen_handler::MountScreenHandler;
use pumpkin_inventory::screen_handler::ClickType;
use pumpkin_inventory::transaction::begin_interaction;
use pumpkin_inventory::{
    anvil::anvil_screen_handler::AnvilScreenHandler, beacon_screen_handler::BeaconScreenHandler,
    cartography_table_screen_handler::CartographyTableScreenHandler,
    grindstone_screen_handler::GrindstoneScreenHandler, loom_screen_handler::LoomScreenHandler,
    smithing_table_screen_handler::SmithingTableScreenHandler,
    stonecutter_screen_handler::StonecutterScreenHandler,
};
use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo;
use pumpkin_protocol::bedrock::{
    client::item_stack_response::ItemStackResponseInfo,
    server::item_stack_request::{ItemStackRequest, ItemStackRequestAction as A},
};
use std::sync::PoisonError;

fn can_insert_stack(handler: &dyn ScreenHandler, index: usize, stack: &ItemStack) -> bool {
    let slot = &handler.get_behaviour().slots[index];
    slot.can_insert(stack)
        && (handler.window_type() != Some(WindowType::Beacon)
            || index != 0
            || stack.item_count <= slot.get_max_item_count_for_stack(stack))
}

/// Whether `slot` may give up its stack and accept `incoming`, like a vanilla slot click.
fn can_swap_into(
    player: &Arc<Player>,
    screen_handler: &dyn ScreenHandler,
    slot: &ItemStackRequestSlotInfo,
    incoming: &ItemStack,
) -> bool {
    let Some(screen_slot) = map_bedrock_container_slot(
        screen_handler,
        slot.container_name.container_name,
        slot.slot_id,
    ) else {
        return true;
    };
    let slot = &screen_handler.get_behaviour().slots[screen_slot];
    slot.can_take_items(player.as_ref())
        && (incoming.is_empty() || can_insert_stack(screen_handler, screen_slot, incoming))
}

/// Takes the output once per repetition, stopping when the ingredients no longer produce it.
/// Returns how many crafts happened.
fn take_crafted_output(
    player: &Player,
    output_slot: &Arc<dyn pumpkin_inventory::slot::Slot>,
    output_stack: &ItemStack,
    repetitions: u8,
) -> u8 {
    let mut crafted = 0;
    for _ in 0..repetitions {
        let current = output_slot.get_cloned_stack();
        if !current.is_same_stack(output_stack) || !output_slot.can_take_items(player) {
            break;
        }
        output_slot.on_take_item(player, output_stack);
        crafted += 1;
        if !output_slot.can_repeat_take() {
            break;
        }
    }
    crafted
}

impl BedrockClient {
    #[allow(clippy::too_many_lines)]
    pub fn handle_item_stack_request(
        &self,
        player: &Arc<Player>,
        packet: pumpkin_protocol::bedrock::server::item_stack_request::SItemStackRequest,
    ) {
        use pumpkin_protocol::bedrock::client::item_stack_response::CItemStackResponse;

        let (responses, inventory_updated) = {
            let current_screen_handler = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut screen_handler = current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if screen_handler.as_any().is::<PluginScreenHandler>() {
                drop(screen_handler);
                drop(current_screen_handler);
                handle_bedrock_plugin_gui_requests(player, packet.requests)
            } else {
                let view_id = screen_handler.get_behaviour().view_id;
                let prepare =
                    player.world().server.upgrade().filter(|server| {
                        match screen_handler.window_type() {
                            Some(WindowType::Smithing) => {
                                server.plugin_manager.has_handlers::<PrepareSmithingEvent>()
                            }
                            None | Some(WindowType::Crafting) => {
                                server
                                    .plugin_manager
                                    .has_handlers::<PrepareItemCraftEvent>()
                                    && ResultSlot::from_handler(&*screen_handler).is_some()
                            }
                            _ => false,
                        }
                    });
                let mut responses = Vec::with_capacity(packet.requests.len());
                if let Some(server) = &prepare {
                    drop(screen_handler);
                    for request in packet.requests {
                        let id = request.request_id;
                        responses.push(
                            prepare_request(
                                player,
                                server,
                                &current_screen_handler,
                                view_id,
                                request,
                            )
                            .unwrap_or_else(|| stack_response(id, 1, Vec::new())),
                        );
                    }
                    let mut handler = current_screen_handler
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if view_id != 0
                        && handler.get_behaviour().view_id == view_id
                        && player.active_view_id() == view_id
                    {
                        handler.send_content_updates();
                    }
                } else {
                    let rejected = view_id == 0 || player.client.closed();
                    let slot_inventories = screen_handler.get_behaviour().inventories();
                    let _gates = begin_interaction(&slot_inventories);
                    for request in packet.requests {
                        responses.push(execute_bedrock_request(
                            player,
                            &mut *screen_handler,
                            request,
                            rejected,
                        ));
                    }
                    screen_handler.send_content_updates();
                }
                let inventory_updated = responses.iter().any(|response| {
                    (prepare.is_some() && response.result != 0)
                        || response.result == 0
                            && response.containers.iter().any(|info| {
                                matches!(
                                    info.full_container_name.container_name,
                                    ContainerName::Inventory
                                        | ContainerName::CombinedHotBarAndInventory
                                        | ContainerName::HotBar
                                )
                            })
                });
                (responses, inventory_updated)
            }
        };

        // Send Bedrock specific responses and updates
        self.try_enqueue_client_packet(&CItemStackResponse { responses });

        if inventory_updated {
            player.update_bedrock_shield_sneaking();
            let slots = player
                .inventory()
                .main_inventory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .map(NetworkItemStackDescriptor::from)
                .collect();
            self.try_enqueue_client_packet(&CInventoryContent {
                container_id: VarUInt(0),
                slots,
                full_container_name: FullContainerName {
                    container_name: ContainerName::Inventory,
                    dynamic_id: None,
                },
                storage_item: NetworkItemStackDescriptor::default(),
            });
        }
        if let Some(server) = player.world().server.upgrade() {
            player.award_crafted_recipes(&server);
            player.flush_inventory_slot_changes(&server);
        }
    }
}

#[allow(clippy::too_many_lines)]
fn handle_bedrock_plugin_gui_requests(
    player: &Arc<Player>,
    requests: Vec<pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequest>,
) -> (
    Vec<pumpkin_protocol::bedrock::client::item_stack_response::ItemStackResponseInfo>,
    bool,
) {
    use pumpkin_protocol::bedrock::client::item_stack_response::ItemStackResponseInfo;

    let server = player.world().server.upgrade();
    let mut responses = Vec::with_capacity(requests.len());
    let mut inventory_updated = false;
    let mut initial_view_id: Option<u64> = None;

    for request in requests {
        let request_id = request.request_id;
        let pre = {
            let current = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let handler = current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let view_id = handler.get_behaviour().view_id;
            let expected = *initial_view_id.get_or_insert(view_id);
            if view_id == 0
                || view_id != expected
                || player.client.closed()
                || player.gamemode.load() == GameMode::Spectator
                || player.living_entity.is_dead_or_dying()
                || !handler.as_any().is::<PluginScreenHandler>()
            {
                None
            } else {
                let gui_id = plugin_gui_id(&*handler);
                let clicks = bedrock_plugin_gui_clicks(player, &*handler, &request.actions);
                let snapshot = bedrock_request_snapshot(&*handler, &request.actions);
                Some((view_id, gui_id, clicks, snapshot))
            }
        };

        let Some((view_id, gui_id, clicks, (old_cursor, slot_snapshots))) = pre else {
            responses.push(ItemStackResponseInfo {
                result: 1,
                client_request_id: request_id,
                containers: Vec::new(),
            });
            continue;
        };

        let cancelled = if let Some(ref server) = server
            && !clicks.is_empty()
        {
            clicks.into_iter().any(|click| {
                server.plugin_manager.fire_blocking(server, click).cancelled
                    || player.active_view_id() != view_id
            }) || server
                    .plugin_manager
                    .fire_blocking(
                        server,
                        crate::plugin::api::events::inventory::inventory_interact::InventoryInteractEvent::new(
                            player.clone(),
                            view_id,
                            gui_id,
                        ),
                    )
                    .cancelled
                || player.active_view_id() != view_id
        } else {
            false
        };

        let (response, change, rejected) = {
            let current = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut screen_handler = current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let inventory = screen_handler
                .as_any()
                .downcast_ref::<PluginScreenHandler>()
                .map(|menu| menu.inventory.clone());
            let interaction = inventory
                .as_ref()
                .map(|inv| inv.interaction.try_lock())
                .transpose();
            let slot_inventories = screen_handler.get_behaviour().inventories();
            let _gates = begin_interaction(&slot_inventories);
            let stale = {
                let b = screen_handler.get_behaviour();
                let cur = b
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                !old_cursor.is_same_stack(&cur)
                    || slot_snapshots.iter().any(|(raw_slot, old_slot)| {
                        b.slots
                            .get(*raw_slot)
                            .is_none_or(|s| !old_slot.is_same_stack(&s.get_cloned_stack()))
                    })
            };
            let rejected = cancelled
                || stale
                || interaction.is_err()
                || screen_handler.get_behaviour().view_id != view_id
                || player.client.closed()
                || player.gamemode.load() == GameMode::Spectator
                || player.living_entity.is_dead_or_dying()
                || request
                    .actions
                    .iter()
                    .any(|action| touches_restricted_slot(&*screen_handler, action));
            let before = server
                .as_ref()
                .filter(|_| !rejected)
                .and_then(|s| InventoryContentsChangeEvent::snapshot(s, &*screen_handler));
            let resp = execute_bedrock_request(player, &mut *screen_handler, request, rejected);
            if screen_handler.get_behaviour().view_id == view_id && !player.client.closed() {
                screen_handler.send_content_updates();
            }
            let change = InventoryContentsChangeEvent::changes(
                player,
                &*screen_handler,
                InventoryChangeCause::BedrockRequest,
                before,
            );
            (resp, change, rejected)
        };

        if (!rejected && response.result != 0)
            || (response.result == 0
                && response.containers.iter().any(|info| {
                    matches!(
                        info.full_container_name.container_name,
                        ContainerName::Inventory
                            | ContainerName::CombinedHotBarAndInventory
                            | ContainerName::HotBar
                    )
                }))
        {
            inventory_updated = true;
        }
        responses.push(response);
        if let Some(ref server) = server
            && let Some(change) = change
        {
            InventoryContentsChangeEvent::fire(server, change);
        }
    }
    (responses, inventory_updated)
}

fn bedrock_request_snapshot(
    screen_handler: &dyn ScreenHandler,
    actions: &[pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction],
) -> (ItemStack, Vec<(usize, ItemStack)>) {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;

    let behaviour = screen_handler.get_behaviour();
    let cursor = behaviour
        .cursor_stack
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let mut slots: Vec<(usize, ItemStack)> = Vec::new();
    let mut record = |slot: &ItemStackRequestSlotInfo| {
        if let Some(index) = map_bedrock_container_slot(
            screen_handler,
            slot.container_name.container_name,
            slot.slot_id,
        ) && index < behaviour.slots.len()
            && !slots.iter().any(|(existing, _)| *existing == index)
        {
            slots.push((index, behaviour.slots[index].get_cloned_stack()));
        }
    };
    for action in actions {
        match action {
            A::Take {
                source,
                destination,
                ..
            }
            | A::Place {
                source,
                destination,
                ..
            } => {
                record(source);
                record(destination);
            }
            A::Swap { slot1, slot2 } => {
                record(slot1);
                record(slot2);
            }
            A::Drop { source, .. } | A::Destroy { source, .. } | A::Consume { source, .. } => {
                record(source);
            }
            _ => {}
        }
    }
    (cursor, slots)
}

pub(crate) const fn smithing_ui_slot(index: usize) -> Option<(ContainerName, u8)> {
    match index {
        0 => Some((ContainerName::SmithingTableTemplate, 53)),
        1 => Some((ContainerName::SmithingTableInput, 51)),
        2 => Some((ContainerName::SmithingTableMaterial, 52)),
        3 => Some((ContainerName::SmithingTableResultPreview, 50)),
        _ => None,
    }
}

fn record_smithing_slot(updates: &mut Vec<SlotUpdate>, index: usize, stack: &ItemStack) {
    if let Some((container_name, slot)) = smithing_ui_slot(index) {
        record_update(
            updates,
            FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot,
            stack,
        );
    }
}

fn record_grid(screen_handler: &dyn ScreenHandler, updates: &mut Vec<SlotUpdate>) {
    let is_player = screen_handler.window_type().is_none();
    let bedrock_grid_start = if is_player { 28 } else { 32 };
    let grid_size = if is_player { 4 } else { 9 };
    for i in 0..grid_size {
        let grid_slot_index = 1 + i;
        let grid_slot = screen_handler.get_behaviour().slots[grid_slot_index].clone();
        let grid_stack = grid_slot.get_cloned_stack();
        record_update(
            updates,
            FullContainerName {
                container_name: ContainerName::CraftingInput,
                dynamic_id: None,
            },
            (bedrock_grid_start + i) as u8,
            &grid_stack,
        );
    }
}

#[allow(clippy::too_many_lines)]
fn prepare_request(
    player: &Arc<Player>,
    server: &Arc<Server>,
    current: &std::sync::Mutex<dyn ScreenHandler>,
    view_id: u64,
    request: ItemStackRequest,
) -> Option<ItemStackResponseInfo> {
    let mut handler = current.lock().unwrap_or_else(PoisonError::into_inner);
    let inventories = handler.get_behaviour().inventories();
    let mut gates = begin_interaction(&inventories);
    if view_id == 0
        || handler.get_behaviour().view_id != view_id
        || player.active_view_id() != view_id
        || request
            .actions
            .iter()
            .any(|a| touches_restricted_slot(&*handler, a))
    {
        return None;
    }
    let smithing = handler.window_type() == Some(WindowType::Smithing);
    let output_index = if smithing { 3 } else { 0 };
    let inputs = if smithing {
        0..3
    } else {
        1..1 + ResultSlot::from_handler(&*handler)?.inventory.size()
    };
    let output = handler.get_behaviour().slots[output_index].clone();
    let request_id = request.request_id;
    let mut updates = Vec::new();
    let mut result = 0;
    let mut plan = if request
        .actions
        .iter()
        .any(|a| matches!(a, A::CraftRecipe { .. } | A::CraftRecipeAuto { .. }))
    {
        Some(plan_delivery(&*handler, &request.actions, true)?)
    } else {
        // A bare output transfer would bypass preparation and the batch payment checks.
        if !matches!(request.actions.first(), Some(A::CraftCreative { .. }))
            && request.actions.iter().any(|action| match action {
                A::Take { source, .. }
                | A::Place { source, .. }
                | A::Drop { source, .. }
                | A::Consume { source, .. }
                | A::Destroy { source, .. } => get_output_screen_slot(&*handler, source).is_some(),
                A::Swap { slot1, slot2 } => {
                    get_output_screen_slot(&*handler, slot1).is_some()
                        || get_output_screen_slot(&*handler, slot2).is_some()
                }
                _ => false,
            })
        {
            return None;
        }
        let before = smithing.then(|| snapshot_inputs(&*handler, inputs.clone()));
        (result, updates) = apply_bedrock_request(player, &mut *handler, request, false, false);
        if before.is_some_and(|before| {
            !same_inputs(&before, &snapshot_inputs(&*handler, inputs.clone()))
        }) {
            handler
                .as_any()
                .downcast_ref::<SmithingTableScreenHandler>()?
                .update_output();
        }
        None
    };
    let mut took_result = false;
    loop {
        // Refill through the grid listener without sending the unprepared output.
        // The packet's final sync publishes the result after all callbacks.
        if !smithing {
            let sync = handler.get_behaviour_mut().sync_handler.take();
            for index in inputs.clone() {
                let stack = handler.get_behaviour().slots[index].get_cloned_stack();
                handler.update_tracked_slot(index, stack);
            }
            handler.get_behaviour_mut().sync_handler = sync;
        }
        let computed = output.get_cloned_stack();
        let (prepared, revision) = if let Some(slot) = ResultSlot::from_handler(&*handler) {
            (slot.preview_prepared(), slot.preview_revision())
        } else {
            let table = handler
                .as_any()
                .downcast_ref::<SmithingTableScreenHandler>()?;
            (table.preview_prepared(), table.preview_revision())
        };
        if !computed.is_empty() && !prepared {
            let matrix = snapshot_inputs(&*handler, inputs.clone());
            let recipe = ResultSlot::from_handler(&*handler).and_then(ResultSlot::match_recipe);
            drop(gates);
            drop(handler);
            let result = if smithing {
                let event = PrepareSmithingEvent::new(player.clone(), None)
                    .with_result(Some(computed.clone()));
                server.plugin_manager.fire_blocking(server, event).result
            } else {
                let key = recipe
                    .as_ref()
                    .and_then(|r| r.recipe_id.clone())
                    .unwrap_or_else(|| computed.item.registry_key.to_string());
                let event = PrepareItemCraftEvent::new(player.clone(), key).with_details(
                    Some(computed.clone()),
                    matrix
                        .iter()
                        .map(|s| (!s.is_empty()).then(|| s.clone()))
                        .collect(),
                    recipe.is_some_and(|r| r.is_repair),
                );
                let event = server.plugin_manager.fire_blocking(server, event);
                if event.cancelled { None } else { event.result }
            };
            handler = current.lock().unwrap_or_else(PoisonError::into_inner);
            gates = begin_interaction(&inventories);
            if player.active_view_id() != view_id || handler.get_behaviour().view_id != view_id {
                return None;
            }
            if !computed.is_same_stack(&output.get_cloned_stack())
                || !same_inputs(&matrix, &snapshot_inputs(&*handler, inputs.clone()))
            {
                if took_result {
                    break;
                }
                return None;
            }
            let result = result.unwrap_or_else(|| ItemStack::EMPTY.clone());
            let result = if computed.is_same_stack(&result) {
                computed
            } else {
                result
            };
            let applied = if let Some(slot) = ResultSlot::from_handler(&*handler) {
                slot.set_preview_result(revision, result)
            } else {
                handler
                    .as_any()
                    .downcast_ref::<SmithingTableScreenHandler>()?
                    .set_preview_result(revision, result)
            };
            if !applied {
                if took_result {
                    break;
                }
                return None;
            }
        }
        let Some(plan) = &mut plan else {
            break;
        };
        if plan.destinations.iter().all(|d| d.remaining == 0) {
            break;
        }
        if !output.get_cloned_stack().is_same_stack(&plan.output)
            || (took_result && !output.can_repeat_take())
            || !output.can_take_items(player.as_ref())
            || plan.destinations.iter().any(|d| {
                !d.stack
                    .is_same_stack(&get_slot_stack(&*handler, d.slot, None))
            })
        {
            if !took_result {
                return None;
            }
            break;
        }
        plan.deliver(player, &mut *handler, plan.output.item_count);
        output.on_take_item(player.as_ref(), &plan.output);
        took_result = true;
    }
    // Keep completed crafts and correct the client's remaining predictions.
    if let Some(plan) = plan {
        plan.record_destinations(&*handler, &mut updates);
        if smithing {
            record_specialized_container_input_updates(&*handler, &mut updates);
        } else {
            record_grid(&*handler, &mut updates);
        }
    }
    if smithing {
        record_smithing_slot(&mut updates, 3, &output.get_cloned_stack());
    } else if handler.window_type().is_none() {
        record_update(
            &mut updates,
            FullContainerName {
                container_name: ContainerName::CraftingOutputPreview,
                dynamic_id: None,
            },
            0,
            &output.get_cloned_stack(),
        );
    }
    Some(stack_response(request_id, result, updates))
}

fn snapshot_inputs(handler: &dyn ScreenHandler, inputs: std::ops::Range<usize>) -> Vec<ItemStack> {
    handler.get_behaviour().slots[inputs]
        .iter()
        .map(|s| s.get_cloned_stack())
        .collect()
}

fn same_inputs(before: &[ItemStack], after: &[ItemStack]) -> bool {
    before.iter().zip(after).all(|(a, b)| a.is_same_stack(b))
}

struct DeliveryPlan<'a> {
    output: ItemStack,
    crafts: u8,
    destinations: Vec<Delivery<'a>>,
}

struct Delivery<'a> {
    index: Option<usize>,
    slot: &'a ItemStackRequestSlotInfo,
    stack: ItemStack,
    remaining: u8,
}

impl DeliveryPlan<'_> {
    fn record_destinations(&self, handler: &dyn ScreenHandler, updates: &mut Vec<SlotUpdate>) {
        for delivery in &self.destinations {
            let slot = delivery.slot;
            record_update(
                updates,
                slot.container_name.clone(),
                slot.slot_id,
                &get_slot_stack(handler, slot, None),
            );
        }
    }

    fn deliver(&mut self, player: &Player, handler: &mut dyn ScreenHandler, mut count: u8) {
        for Delivery {
            slot,
            stack,
            remaining,
            ..
        } in &mut self.destinations
        {
            if count == 0 {
                break;
            }
            if *remaining == 0 {
                continue;
            }
            let amount = count.min(*remaining);
            if stack.is_empty() {
                *stack = self.output.copy_with_count(amount);
            } else {
                stack.increment(amount);
            }
            update_slot_stack(player, handler, slot, stack.clone());
            count -= amount;
            *remaining -= amount;
        }
        debug_assert_eq!(count, 0);
    }
}

// Validate the full predicted delivery before charging the first set of ingredients.
#[allow(clippy::too_many_lines)]
fn plan_delivery<'a>(
    handler: &dyn ScreenHandler,
    actions: &'a [A],
    check_prediction: bool,
) -> Option<DeliveryPlan<'a>> {
    let smithing = handler.window_type() == Some(WindowType::Smithing);
    let (A::CraftRecipe { repetitions, .. } | A::CraftRecipeAuto { repetitions, .. }) =
        actions.first()?
    else {
        return None;
    };
    let output_slot = handler.get_behaviour().slots[if smithing { 3 } else { 0 }].clone();
    let output = output_slot.get_cloned_stack();
    if output.is_empty() {
        return None;
    }
    let crafts = if smithing {
        (*repetitions).max(1)
    } else {
        *repetitions
    };
    let mut remaining = output.item_count.checked_mul(crafts)?;
    if crafts == 0
        || (smithing
            && (0..3).any(|index| {
                handler.get_behaviour().slots[index]
                    .get_cloned_stack()
                    .item_count
                    < crafts
            }))
        || (!smithing && crafts > output_slot.get_max_item_count())
    {
        return None;
    }

    let mut deliveries: Vec<Delivery> = Vec::new();
    let mut consumed = [false; 3];
    for action in &actions[1..] {
        match action {
            A::CraftResultsDeprecated { .. } if !check_prediction => {}
            A::CraftResultsDeprecated {
                result_items,
                times_crafted,
            } => {
                let [predicted] = result_items.as_slice() else {
                    return None;
                };
                let mapping = pumpkin_data::item::JavaToBedrockItemMapping::from_java_item_id(
                    output.item.id,
                )?;
                let identifier = predicted.identifier.as_deref()?;
                if *times_crafted != crafts
                    || predicted.count != u16::from(output.item_count)
                    || identifier.trim_start_matches("minecraft:")
                        != mapping
                            .bedrock_item
                            .registry_key
                            .trim_start_matches("minecraft:")
                {
                    return None;
                }
            }
            A::Consume { source, count } => {
                let name = source.container_name.container_name;
                if !smithing {
                    if name != ContainerName::CraftingInput {
                        return None;
                    }
                    continue;
                }
                let index = (0..3).find(|&i| smithing_ui_slot(i).is_some_and(|s| s.0 == name))?;
                if *count != crafts || consumed[index] {
                    return None;
                }
                consumed[index] = true;
            }
            A::Take {
                source,
                destination,
                count,
            }
            | A::Place {
                source,
                destination,
                count,
            } => {
                let preview = if smithing {
                    ContainerName::SmithingTableResultPreview
                } else {
                    ContainerName::CraftingOutputPreview
                };
                let source = source.container_name.container_name;
                if (source != ContainerName::CreatedOutput && source != preview) || *count == 0 {
                    return None;
                }
                remaining = remaining.checked_sub(*count)?;
                let name = destination.container_name.container_name;
                let index = map_bedrock_container_slot(handler, name, destination.slot_id);
                if !matches!(
                    name,
                    ContainerName::Cursor
                        | ContainerName::HotBar
                        | ContainerName::CombinedHotBarAndInventory
                        | ContainerName::Inventory
                ) || (name != ContainerName::Cursor && index.is_none())
                    || deliveries.iter().any(|delivery| delivery.index == index)
                {
                    return None;
                }
                let original = get_slot_stack(handler, destination, None);
                let mut target = original.clone();
                if target.is_empty() {
                    target = output.copy_with_count(*count);
                } else if target.are_items_and_components_equal(&output) {
                    target.item_count = target.item_count.checked_add(*count)?;
                } else {
                    return None;
                }
                if target.item_count > target.get_max_stack_size()
                    || index.is_some_and(|i| !can_insert_stack(handler, i, &target))
                {
                    return None;
                }
                deliveries.push(Delivery {
                    index,
                    slot: destination,
                    stack: original,
                    remaining: *count,
                });
            }
            _ => return None,
        }
    }
    if remaining != 0 {
        return None;
    }

    Some(DeliveryPlan {
        output,
        crafts,
        destinations: deliveries,
    })
}

fn execute_bedrock_request(
    player: &Arc<Player>,
    screen_handler: &mut dyn ScreenHandler,
    request: ItemStackRequest,
    rejected: bool,
) -> pumpkin_protocol::bedrock::client::item_stack_response::ItemStackResponseInfo {
    let id = request.request_id;
    let (result, updates) = apply_bedrock_request(player, screen_handler, request, rejected, true);
    stack_response(id, result, updates)
}

#[allow(clippy::too_many_lines)]
fn apply_bedrock_request(
    player: &Arc<Player>,
    screen_handler: &mut dyn ScreenHandler,
    mut request: ItemStackRequest,
    rejected: bool,
    refresh: bool,
) -> (u8, Vec<SlotUpdate>) {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction;

    let mut created_item: Option<ItemStack> = None;
    let mut crafting_inputs_consumed = false;
    let mut updates = Vec::new();
    let mut result = 0u8; // 0 = Success, 1 = Error

    if rejected
        || request
            .actions
            .iter()
            .any(|action| touches_restricted_slot(screen_handler, action))
    {
        tracing::debug!("Item stack request targets an unavailable or locked slot");
        result = 1;
        request.actions.clear();
    }

    if let Some(handler) = screen_handler
        .as_any_mut()
        .downcast_mut::<SmithingTableScreenHandler>()
        && request.actions.iter().any(|action| {
            matches!(
                action,
                ItemStackRequestAction::CraftRecipe { .. }
                    | ItemStackRequestAction::CraftRecipeAuto { .. }
            )
        })
    {
        if let Some(mut plan) = plan_delivery(handler, &request.actions, false) {
            let crafted = take_crafted_output(
                player,
                &handler.get_behaviour().slots[3],
                &plan.output,
                plan.crafts,
            );
            if crafted == 0 {
                result = 1;
            } else {
                plan.deliver(player, handler, plan.output.item_count * crafted);
                plan.record_destinations(handler, &mut updates);
                record_specialized_container_input_updates(handler, &mut updates);
            }
        } else {
            result = 1;
        }
        request.actions.clear();
    }

    for action in request.actions {
        match action {
            ItemStackRequestAction::CraftCreative {
                creative_item_id,
                repetitions,
            } => {
                if player.gamemode.load() != GameMode::Creative {
                    tracing::debug!(
                        "Non-creative player attempted CraftCreative item stack request"
                    );
                    result = 1;
                    break;
                }
                let index = (creative_item_id.0.saturating_sub(1)) as usize;
                if index < pumpkin_data::bedrock_creative::CREATIVE_ENTRIES.len() {
                    let entry = pumpkin_data::bedrock_creative::CREATIVE_ENTRIES[index];
                    if let Some(mapping) =
                        pumpkin_data::item::JavaToBedrockItemMapping::from_bedrock(
                            entry.item_id,
                            entry.item_aux_value,
                        )
                    {
                        // Bedrock `repetitions` represents how many stacks to create; use the item's max stack size
                        let max_stack =
                            ItemStack::static_new_java(1, mapping.java_item).get_max_stack_size();
                        let count =
                            ((max_stack as u16) * (repetitions as u16)).min(u8::MAX as u16) as u8;
                        created_item = Some(ItemStack::new(count, mapping.java_item));
                    } else {
                        tracing::warn!(
                            "Failed to map bedrock item id {} and data {} to Java item",
                            entry.item_id,
                            entry.item_aux_value
                        );
                        result = 1;
                        break;
                    }
                } else {
                    tracing::warn!(
                        "Creative item index {} out of bounds (len: {})",
                        index,
                        pumpkin_data::bedrock_creative::CREATIVE_ENTRIES.len()
                    );
                    result = 1;
                    break;
                }
            }
            ItemStackRequestAction::Take {
                count,
                source,
                destination,
            }
            | ItemStackRequestAction::Place {
                count,
                source,
                destination,
            } => {
                if source.container_name.container_name == destination.container_name.container_name
                    && source.slot_id == destination.slot_id
                {
                    tracing::debug!("Take/Place with identical source and destination");
                    result = 1;
                    break;
                }
                let mut source_stack =
                    get_slot_stack(&*screen_handler, &source, created_item.as_ref());
                if source_stack.is_empty() && created_item.is_none() {
                    tracing::debug!("Source stack is empty in Take/Place");
                    result = 1;
                    break;
                }
                let count = count.min(source_stack.item_count);
                if count > 0 {
                    let mut dest_stack =
                        get_slot_stack(&*screen_handler, &destination, created_item.as_ref());
                    if dest_stack.is_empty() {
                        dest_stack = source_stack.copy_with_count(count);
                    } else if dest_stack.are_items_and_components_equal(&source_stack) {
                        let merged = dest_stack.item_count.saturating_add(count);
                        if merged > dest_stack.get_max_stack_size() {
                            result = 1;
                            break;
                        }
                        dest_stack.item_count = merged;
                    } else {
                        tracing::debug!("Destination stack is not compatible with source stack");
                        result = 1;
                        break;
                    }

                    if let Some(dest_screen_slot) = map_bedrock_container_slot(
                        &*screen_handler,
                        destination.container_name.container_name,
                        destination.slot_id,
                    ) && !can_insert_stack(&*screen_handler, dest_screen_slot, &dest_stack)
                    {
                        result = 1;
                        break;
                    }

                    let merchant_result = screen_handler.window_type()
                        == Some(pumpkin_data::screen::WindowType::Merchant)
                        && matches!(
                            source.container_name.container_name,
                            ContainerName::CreatedOutput
                                | ContainerName::TradeResultPreview
                                | ContainerName::Trade2ResultPreview
                        );
                    if merchant_result {
                        if count != source_stack.item_count {
                            result = 1;
                            break;
                        }
                        let Some(handler) = screen_handler
                                    .as_any_mut()
                                    .downcast_mut::<pumpkin_inventory::merchant::merchant_screen_handler::MerchantScreenHandler>()
                                else {
                                    result = 1;
                                    break;
                                };
                        if !handler.complete_bedrock_trade(player.as_ref()) {
                            result = 1;
                            break;
                        }

                        update_slot_stack(player, handler, &destination, dest_stack.clone());
                        for (container_name, slot_id, screen_slot) in [
                            (ContainerName::Trade2Ingredient1, 4, 0),
                            (ContainerName::Trade2Ingredient2, 5, 1),
                            (ContainerName::Trade2ResultPreview, 50, 2),
                        ] {
                            let stack =
                                handler.get_behaviour().slots[screen_slot].get_cloned_stack();
                            record_update(
                                &mut updates,
                                FullContainerName {
                                    container_name,
                                    dynamic_id: None,
                                },
                                slot_id,
                                &stack,
                            );
                        }
                        record_update(
                            &mut updates,
                            source.container_name.clone(),
                            source.slot_id,
                            ItemStack::EMPTY,
                        );
                        record_update(
                            &mut updates,
                            destination.container_name.clone(),
                            destination.slot_id,
                            &dest_stack,
                        );
                        continue;
                    }

                    if let Some(out_slot) = get_output_screen_slot(&*screen_handler, &source)
                        && !crafting_inputs_consumed
                    {
                        let slot = screen_handler.get_behaviour().slots[out_slot].clone();
                        if !slot.can_take_items(player.as_ref()) {
                            result = 1;
                            break;
                        }
                        slot.on_take_item(
                            player.as_ref(),
                            &source_stack.copy_with_count(count.min(source_stack.item_count)),
                        );
                        record_specialized_container_input_updates(&*screen_handler, &mut updates);
                    }

                    source_stack.decrement(count);
                    if source.container_name.container_name == ContainerName::CreatedOutput
                        && let Some(ref mut stack) = created_item
                    {
                        stack.decrement(count);
                        if stack.is_empty() {
                            created_item = None;
                        }
                    }
                    let source_stack = if source_stack.is_empty() {
                        ItemStack::EMPTY.clone()
                    } else {
                        source_stack
                    };

                    update_slot_stack(player, &mut *screen_handler, &source, source_stack.clone());
                    update_slot_stack(
                        player,
                        &mut *screen_handler,
                        &destination,
                        dest_stack.clone(),
                    );

                    record_update(
                        &mut updates,
                        source.container_name.clone(),
                        source.slot_id,
                        &source_stack,
                    );
                    record_update(
                        &mut updates,
                        destination.container_name.clone(),
                        destination.slot_id,
                        &dest_stack,
                    );
                }
            }
            ItemStackRequestAction::Swap { slot1, slot2 } => {
                if get_output_screen_slot(&*screen_handler, &slot1).is_some()
                    || get_output_screen_slot(&*screen_handler, &slot2).is_some()
                {
                    result = 1;
                    break;
                }

                let stack1 = get_slot_stack(&*screen_handler, &slot1, created_item.as_ref());
                let stack2 = get_slot_stack(&*screen_handler, &slot2, created_item.as_ref());

                if !can_swap_into(player, &*screen_handler, &slot1, &stack2)
                    || !can_swap_into(player, &*screen_handler, &slot2, &stack1)
                {
                    result = 1;
                    break;
                }

                update_slot_stack(player, &mut *screen_handler, &slot1, stack2.clone());
                update_slot_stack(player, &mut *screen_handler, &slot2, stack1.clone());

                record_update(
                    &mut updates,
                    slot1.container_name.clone(),
                    slot1.slot_id,
                    &stack2,
                );
                record_update(
                    &mut updates,
                    slot2.container_name.clone(),
                    slot2.slot_id,
                    &stack1,
                );
            }
            ItemStackRequestAction::Drop {
                count,
                source,
                randomly: _,
            } => {
                let mut source_stack =
                    get_slot_stack(&*screen_handler, &source, created_item.as_ref());
                if source_stack.is_empty() {
                    result = 1;
                    break;
                }
                if let Some(out_slot) = get_output_screen_slot(&*screen_handler, &source)
                    && !crafting_inputs_consumed
                {
                    let slot = screen_handler.get_behaviour().slots[out_slot].clone();
                    if !slot.can_take_items(player.as_ref()) {
                        result = 1;
                        break;
                    }
                    slot.on_take_item(
                        player.as_ref(),
                        &source_stack.copy_with_count(count.min(source_stack.item_count)),
                    );
                    record_specialized_container_input_updates(&*screen_handler, &mut updates);
                }
                let count = count.min(source_stack.item_count);
                if count > 0 {
                    let dropped_stack = source_stack.copy_with_count(count);
                    player.drop_item(dropped_stack);

                    source_stack.decrement(count);
                    let source_stack = if source_stack.is_empty() {
                        ItemStack::EMPTY.clone()
                    } else {
                        source_stack
                    };

                    update_slot_stack(player, &mut *screen_handler, &source, source_stack.clone());

                    record_update(
                        &mut updates,
                        source.container_name.clone(),
                        source.slot_id,
                        &source_stack,
                    );
                }
            }
            ItemStackRequestAction::Destroy { count, source }
            | ItemStackRequestAction::Consume { count, source } => {
                if screen_handler.window_type() == Some(pumpkin_data::screen::WindowType::Merchant)
                    && matches!(
                        source.container_name.container_name,
                        ContainerName::TradeIngredient1
                            | ContainerName::TradeIngredient2
                            | ContainerName::Trade2Ingredient1
                            | ContainerName::Trade2Ingredient2
                    )
                {
                    // MerchantScreenHandler consumes both payment slots atomically when
                    // Bedrock subsequently takes the CreatedOutput result.
                    continue;
                }
                if crafting_inputs_consumed
                    && source.container_name.container_name == ContainerName::CraftingInput
                {
                    let source_stack =
                        get_slot_stack(&*screen_handler, &source, created_item.as_ref());
                    record_update(
                        &mut updates,
                        source.container_name.clone(),
                        source.slot_id,
                        &source_stack,
                    );
                    continue;
                }

                let mut source_stack =
                    get_slot_stack(&*screen_handler, &source, created_item.as_ref());
                if source_stack.is_empty() {
                    result = 1;
                    break;
                }
                let count = count.min(source_stack.item_count);
                if count > 0 {
                    source_stack.decrement(count);
                    let source_stack = if source_stack.is_empty() {
                        ItemStack::EMPTY.clone()
                    } else {
                        source_stack
                    };

                    update_slot_stack(player, &mut *screen_handler, &source, source_stack.clone());

                    record_update(
                        &mut updates,
                        source.container_name.clone(),
                        source.slot_id,
                        &source_stack,
                    );
                }
            }
            ItemStackRequestAction::CraftRecipe {
                recipe_id,
                repetitions,
            }
            | ItemStackRequestAction::CraftRecipeAuto {
                recipe_id,
                repetitions,
            } => {
                if screen_handler.window_type() == Some(pumpkin_data::screen::WindowType::Merchant)
                {
                    let Some(handler) = screen_handler
                                .as_any_mut()
                                .downcast_mut::<pumpkin_inventory::merchant::merchant_screen_handler::MerchantScreenHandler>()
                            else {
                                result = 1;
                                break;
                            };
                    let trade = recipe_id.0.saturating_sub(1) as usize;
                    if trade >= handler.offers.len() {
                        result = 1;
                        break;
                    }
                    handler.set_selected_offer(trade);
                    for (container_name, slot_id, screen_slot) in [
                        (ContainerName::Trade2Ingredient1, 4, 0),
                        (ContainerName::Trade2Ingredient2, 5, 1),
                        (ContainerName::Trade2ResultPreview, 50, 2),
                    ] {
                        let stack = handler.get_behaviour().slots[screen_slot].get_cloned_stack();
                        record_update(
                            &mut updates,
                            FullContainerName {
                                container_name,
                                dynamic_id: None,
                            },
                            slot_id,
                            &stack,
                        );
                    }
                    continue;
                }

                if screen_handler.window_type()
                    == Some(pumpkin_data::screen::WindowType::Stonecutter)
                {
                    let Some(handler) = screen_handler
                        .as_any_mut()
                        .downcast_mut::<StonecutterScreenHandler>()
                    else {
                        result = 1;
                        break;
                    };
                    let input_stack = handler.input_inventory.get_stack(0);
                    if input_stack.is_empty() {
                        result = 1;
                        break;
                    }
                    let available = handler.recipes_for_input();
                    let crate::net::ClientPlatform::Bedrock(bedrock) = player.client.as_ref()
                    else {
                        result = 1;
                        break;
                    };
                    let server = player.world().server.upgrade();
                    let Some(idx) =
                        crate::net::bedrock::recipe::resolve_stonecutter_choice_for_player(
                            bedrock,
                            server.as_deref(),
                            recipe_id.0,
                            &available,
                        )
                    else {
                        result = 1;
                        break;
                    };

                    handler.set_selected_recipe(Some(idx));
                    handler.update_output();

                    let output_slot = handler.get_behaviour().slots[1].clone();
                    let output_stack = output_slot.get_cloned_stack();
                    if output_stack.is_empty() {
                        result = 1;
                        break;
                    }

                    let crafted = take_crafted_output(
                        player.as_ref(),
                        &output_slot,
                        &output_stack,
                        repetitions.max(1),
                    );
                    if crafted == 0 {
                        result = 1;
                        break;
                    }
                    let mut total_crafted = output_stack.clone();
                    total_crafted.item_count = total_crafted.item_count.saturating_mul(crafted);
                    created_item = Some(total_crafted);
                    crafting_inputs_consumed = true;

                    record_specialized_container_input_updates(&*screen_handler, &mut updates);
                    record_preview_update(
                        &mut updates,
                        ContainerName::StonecutterResultPreview,
                        1,
                        &output_stack,
                    );
                    continue;
                }

                if screen_handler.window_type()
                    == Some(pumpkin_data::screen::WindowType::Enchantment)
                {
                    let button_id = if recipe_id.0 < 3 {
                        recipe_id.0 as i32
                    } else {
                        recipe_id.0.saturating_sub(1) as i32
                    };
                    if (0..3).contains(&button_id)
                        && screen_handler.on_button_click(player.as_ref(), button_id)
                    {
                        let enchanted_item =
                            screen_handler.get_behaviour().slots[0].get_cloned_stack();
                        let lapis_item = screen_handler.get_behaviour().slots[1].get_cloned_stack();
                        record_update(
                            &mut updates,
                            FullContainerName {
                                container_name: ContainerName::EnchantingInput,
                                dynamic_id: None,
                            },
                            0,
                            &enchanted_item,
                        );
                        record_update(
                            &mut updates,
                            FullContainerName {
                                container_name: ContainerName::EnchantingMaterial,
                                dynamic_id: None,
                            },
                            1,
                            &lapis_item,
                        );
                    } else {
                        result = 1;
                        break;
                    }
                    continue;
                }

                let is_crafting_screen = (screen_handler.window_type().is_none()
                    || screen_handler.window_type()
                        == Some(pumpkin_data::screen::WindowType::Crafting))
                    && !screen_handler.as_any().is::<PluginScreenHandler>();
                if !is_crafting_screen {
                    result = 1;
                    break;
                }

                if repetitions > 0 {
                    screen_handler.update_to_client();

                    let is_player = screen_handler.window_type().is_none();
                    let grid_size = if is_player { 4 } else { 9 };

                    for i in 0..grid_size {
                        let grid_slot_index = 1 + i;
                        let grid_slot =
                            screen_handler.get_behaviour().slots[grid_slot_index].clone();
                        let grid_stack = grid_slot.get_cloned_stack();
                        tracing::debug!(
                            "Crafting Grid slot {i} (slot index {grid_slot_index}): Item ID: {}, Count: {}",
                            grid_stack.item.id,
                            grid_stack.item_count
                        );
                    }

                    let output_slot = screen_handler.get_behaviour().slots[0].clone();
                    let output_stack = output_slot.get_cloned_stack();

                    if output_stack.is_empty() || repetitions > output_slot.get_max_item_count() {
                        tracing::warn!("Client sent an invalid crafting request");
                        result = 1;
                        break;
                    }

                    let crafted = take_crafted_output(
                        player.as_ref(),
                        &output_slot,
                        &output_stack,
                        repetitions,
                    );
                    if crafted == 0 {
                        result = 1;
                        break;
                    }
                    let mut total_crafted = output_stack;
                    total_crafted.item_count = total_crafted.item_count.saturating_mul(crafted);
                    created_item = Some(total_crafted);
                    crafting_inputs_consumed = true;

                    record_grid(&*screen_handler, &mut updates);
                }
            }
            ItemStackRequestAction::BeaconPayment {
                primary_effect_id,
                secondary_effect_id,
            } => {
                let Some(beacon_handler) = screen_handler
                    .as_any_mut()
                    .downcast_mut::<BeaconScreenHandler>()
                else {
                    result = 1;
                    break;
                };
                if beacon_handler.can_use(player.as_ref())
                    && beacon_handler.update_effects(
                        player.as_ref(),
                        (primary_effect_id.0 > 0).then(|| primary_effect_id.0 - 1),
                        (secondary_effect_id.0 > 0).then(|| secondary_effect_id.0 - 1),
                    )
                {
                    let payment_stack = beacon_handler.get_behaviour().slots[0].get_stack();
                    record_update(
                        &mut updates,
                        FullContainerName {
                            container_name: ContainerName::BeaconPayment,
                            dynamic_id: None,
                        },
                        0,
                        &payment_stack,
                    );
                } else {
                    result = 1;
                    break;
                }
            }
            ItemStackRequestAction::MineBlock {
                hotbar_slot,
                predicted_durability: _,
                stack_id: _,
            } => {
                if (0..9).contains(&hotbar_slot.0)
                    && let Some(screen_slot) = map_bedrock_container_slot(
                        &*screen_handler,
                        ContainerName::HotBar,
                        hotbar_slot.0 as u8,
                    )
                    && let Some(slot) = screen_handler.get_behaviour().slots.get(screen_slot)
                {
                    let current_stack = slot.get_cloned_stack();
                    record_update(
                        &mut updates,
                        FullContainerName {
                            container_name: ContainerName::HotBar,
                            dynamic_id: None,
                        },
                        hotbar_slot.0 as u8,
                        &current_stack,
                    );
                }
            }
            ItemStackRequestAction::Optional {
                recipe_id: _,
                filter_string_index,
            } => {
                if screen_handler.window_type() == Some(pumpkin_data::screen::WindowType::Anvil)
                    && let Some(anvil) = screen_handler
                        .as_any_mut()
                        .downcast_mut::<AnvilScreenHandler>()
                {
                    let name = if filter_string_index >= 0
                        && (filter_string_index as usize) < request.filter_strings.len()
                    {
                        &request.filter_strings[filter_string_index as usize]
                    } else if let Some(first) = request.filter_strings.first() {
                        first
                    } else {
                        ""
                    };
                    anvil.set_item_name(name, player.has_infinite_materials());
                    let result_stack = anvil.inventory.get_stack(2);
                    record_preview_update(
                        &mut updates,
                        ContainerName::AnvilResultPreview,
                        2,
                        &result_stack,
                    );
                }
            }
            ItemStackRequestAction::Grindstone {
                recipe_id: _,
                repair_cost: _,
                repetitions: _,
            } => {
                if screen_handler.window_type()
                    == Some(pumpkin_data::screen::WindowType::Grindstone)
                    && let Some(grindstone) = screen_handler
                        .as_any_mut()
                        .downcast_mut::<GrindstoneScreenHandler>()
                {
                    grindstone.create_result();
                    let result_stack = grindstone.inventory.get_stack(2);
                    record_preview_update(
                        &mut updates,
                        ContainerName::GrindstoneResultPreview,
                        2,
                        &result_stack,
                    );
                }
            }
            ItemStackRequestAction::Loom {
                pattern_id,
                repetitions: _,
            } => {
                if screen_handler.window_type() == Some(pumpkin_data::screen::WindowType::Loom)
                    && let Some(loom) = screen_handler
                        .as_any_mut()
                        .downcast_mut::<LoomScreenHandler>()
                {
                    loom.select_pattern(&pattern_id);
                    let result_stack = loom.output_inventory.get_stack(0);
                    record_preview_update(
                        &mut updates,
                        ContainerName::LoomResultPreview,
                        3,
                        &result_stack,
                    );
                }
            }
            ItemStackRequestAction::CraftResultsDeprecated { .. }
            | ItemStackRequestAction::CraftDiscPress { .. }
            | ItemStackRequestAction::Create { .. }
            | ItemStackRequestAction::LabTableCombine
            | ItemStackRequestAction::CraftNonImplemented => {
                // Successful no-ops to prevent client-side transaction rollbacks
            }
        }
    }

    if result == 0 && refresh {
        refresh_specialized_screen_results(
            player.as_ref(),
            screen_handler,
            &request.filter_strings,
            &mut updates,
        );
    }

    (result, updates)
}

fn stack_response(
    request_id: VarInt,
    result: u8,
    updates: Vec<SlotUpdate>,
) -> ItemStackResponseInfo {
    use pumpkin_protocol::bedrock::client::item_stack_response::{
        ItemStackResponseContainerInfo, ItemStackResponseSlotInfo,
    };
    let mut container_infos = Vec::new();
    if result == 0 {
        for update in updates {
            let container_info =
                container_infos
                    .iter_mut()
                    .find(|info: &&mut ItemStackResponseContainerInfo| {
                        info.full_container_name == update.container_name
                    });

            let slot_info = ItemStackResponseSlotInfo {
                requested_slot: update.slot_id,
                slot: update.slot_id,
                amount: update.count,
                item_stack_net_id: update.stack_id,
                custom_name: String::new(),
                filtered_custom_name: String::new(),
                durability_correction: VarInt(0),
            };

            if let Some(info) = container_info {
                info.slots.push(slot_info);
            } else {
                container_infos.push(ItemStackResponseContainerInfo {
                    full_container_name: update.container_name,
                    slots: vec![slot_info],
                });
            }
        }
    }

    ItemStackResponseInfo {
        result,
        client_request_id: request_id,
        containers: container_infos,
    }
}

type BedrockClickTarget = (Option<usize>, ClickType, InventoryAction);

/// Maps a Bedrock `ItemStackRequest` on a plugin GUI to one synthetic click per container slot
/// it touches, or a single click when it only touches the player's own slots or the cursor.
fn bedrock_plugin_gui_targets(
    screen_handler: &dyn ScreenHandler,
    actions: &[pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction],
) -> Vec<BedrockClickTarget> {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;

    let behaviour = screen_handler.get_behaviour();
    let container_slots = behaviour.container_slots;
    let map = |slot: &ItemStackRequestSlotInfo| {
        map_bedrock_container_slot(
            screen_handler,
            slot.container_name.container_name,
            slot.slot_id,
        )
        .filter(|&index| index < behaviour.slots.len())
    };
    let is_cursor = |slot: &ItemStackRequestSlotInfo| {
        slot.container_name.container_name == ContainerName::Cursor
    };

    let mut targets: Vec<BedrockClickTarget> = Vec::new();
    let mut fallback: Option<BedrockClickTarget> = None;
    for action in actions {
        // The slot the player acted on comes first.
        let (slots, click, inv_action) = match action {
            A::Take {
                source,
                destination,
                ..
            }
            | A::Place {
                source,
                destination,
                ..
            } => {
                let taking = matches!(action, A::Take { .. });
                let (click, inv_action) = if !is_cursor(source) && !is_cursor(destination) {
                    (ClickType::ShiftLeft, InventoryAction::QuickMove)
                } else if taking {
                    (ClickType::Left, InventoryAction::Pickup)
                } else {
                    (ClickType::Left, InventoryAction::Place)
                };
                let slots = if taking {
                    [map(source), map(destination)]
                } else {
                    [map(destination), map(source)]
                };
                (slots, click, inv_action)
            }
            A::Swap { slot1, slot2 } => (
                [map(slot1), map(slot2)],
                ClickType::Left,
                InventoryAction::Exchange,
            ),
            A::Drop { source, .. } | A::Destroy { source, .. } | A::Consume { source, .. } => {
                if fallback.is_none() && is_cursor(source) {
                    fallback = Some((None, ClickType::Drop, InventoryAction::Drop));
                }
                ([map(source), None], ClickType::Drop, InventoryAction::Drop)
            }
            _ => continue,
        };
        for index in slots.into_iter().flatten() {
            let target = (Some(index), click, inv_action);
            if index >= container_slots {
                fallback.get_or_insert(target);
            } else if !targets.iter().any(|(slot, _, _)| *slot == Some(index)) {
                targets.push(target);
            }
        }
    }
    if targets.is_empty() {
        targets.extend(fallback);
    }
    targets
}

fn bedrock_plugin_gui_clicks(
    player: &Arc<Player>,
    screen_handler: &dyn ScreenHandler,
    actions: &[pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction],
) -> Vec<InventoryClickEvent> {
    let b = screen_handler.get_behaviour();
    let cursor_item = {
        let cursor = b
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (!cursor.is_empty()).then(|| cursor.clone())
    };
    bedrock_plugin_gui_targets(screen_handler, actions)
        .into_iter()
        .filter_map(|(raw_slot, click_type, action)| {
            let (slot_i16, clicked_item, target, local_slot, button_id) = if let Some(raw_slot) =
                raw_slot
            {
                let slot_i16 = i16::try_from(raw_slot).ok()?;
                let slot = b.slots.get(raw_slot)?;
                let clicked_item = Some(slot.get_cloned_stack()).filter(|item| !item.is_empty());
                let (player_slot, local_slot) = slot_binding(screen_handler, slot.as_ref());
                let target = if player_slot {
                    InventoryTarget::Player
                } else {
                    InventoryTarget::Container
                };
                let button_id = b
                    .slot_rules
                    .get(raw_slot)
                    .copied()
                    .flatten()
                    .and_then(|rule| rule.button);
                (slot_i16, clicked_item, target, local_slot, button_id)
            } else {
                (-999, None, InventoryTarget::Outside, None, None)
            };
            let mut click = InventoryClickEvent::new(
                player,
                screen_handler.window_type(),
                click_type,
                slot_i16,
                slot_i16,
                clicked_item,
                cursor_item.clone(),
                -1,
            );
            click.view_id = b.view_id;
            click.gui_id = plugin_gui_id(screen_handler);
            click.slot_target = target;
            click.local_slot = local_slot;
            click.action = action;
            click.button_id = button_id;
            Some(click)
        })
        .collect()
}

/// Reject the whole request before earlier actions can change the cursor or inventory.
fn touches_restricted_slot(
    screen_handler: &dyn ScreenHandler,
    action: &pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
) -> bool {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;
    let behaviour = screen_handler.get_behaviour();
    let blocked = |slot: &ItemStackRequestSlotInfo, take: bool, put: bool| {
        let name = slot.container_name.container_name;
        if name == ContainerName::Cursor {
            return false;
        }
        if name == ContainerName::CreatedOutput
            && !screen_handler.as_any().is::<PluginScreenHandler>()
        {
            return false;
        }
        let Some(index) = map_bedrock_container_slot(screen_handler, name, slot.slot_id) else {
            return true;
        };
        index >= behaviour.slots.len()
            || (take && !behaviour.can_grab_from_slot(index))
            || (put && !behaviour.can_put_in_slot(index))
    };
    match action {
        A::CraftRecipe { .. } | A::CraftRecipeAuto { .. } => {
            screen_handler.as_any().is::<PluginScreenHandler>()
        }
        A::Take {
            source,
            destination,
            ..
        }
        | A::Place {
            source,
            destination,
            ..
        } => blocked(source, true, false) || blocked(destination, false, true),
        A::Swap { slot1, slot2 } => blocked(slot1, true, true) || blocked(slot2, true, true),
        A::Drop { source, .. } | A::Destroy { source, .. } | A::Consume { source, .. } => {
            blocked(source, true, false)
        }
        _ => false,
    }
}

#[allow(clippy::too_many_lines)]
pub(crate) fn map_bedrock_container_slot(
    screen_handler: &dyn ScreenHandler,
    container_name: ContainerName,
    slot_id: u8,
) -> Option<usize> {
    let mount_equip_slot = screen_handler
        .as_any()
        .downcast_ref::<MountScreenHandler>()
        .and_then(|mount| mount.bedrock_equip_slot);
    let is_player_screen = screen_handler.window_type().is_none() && mount_equip_slot.is_none();
    let container_slots = if screen_handler.as_any().is::<PluginScreenHandler>() {
        screen_handler.get_behaviour().container_slots
    } else {
        screen_handler
            .get_behaviour()
            .slots
            .len()
            .saturating_sub(PlayerInventory::MAIN_SIZE)
    };

    if let Some(equip_slot) = mount_equip_slot {
        match container_name {
            ContainerName::HorseEquip => return Some(equip_slot),
            ContainerName::LevelEntity => {
                let slot = slot_id as usize + 1;
                return (slot >= MountScreenHandler::SLOT_INVENTORY_START
                    && slot < container_slots)
                    .then_some(slot);
            }
            _ => {}
        }
    }

    match container_name {
        ContainerName::HotBar => {
            if slot_id < 9 {
                let slot = if is_player_screen {
                    36 + slot_id as usize
                } else {
                    container_slots + 27 + slot_id as usize
                };
                (slot < screen_handler.get_behaviour().slots.len()).then_some(slot)
            } else {
                None
            }
        }
        ContainerName::Inventory | ContainerName::CombinedHotBarAndInventory => {
            let slot = if slot_id < 9 {
                if is_player_screen {
                    Some(36 + slot_id as usize)
                } else {
                    Some(container_slots + 27 + slot_id as usize)
                }
            } else if slot_id < 36 {
                if is_player_screen {
                    Some(slot_id as usize)
                } else {
                    Some(container_slots + (slot_id - 9) as usize)
                }
            } else {
                None
            };
            slot.filter(|&index| index < screen_handler.get_behaviour().slots.len())
        }
        // Armor and offhand live only on the player's own screen.
        ContainerName::Armor => (is_player_screen && slot_id < 4).then(|| 5 + slot_id as usize),
        ContainerName::Offhand => {
            (is_player_screen && u32::from(slot_id) <= super::OFF_HAND_BEDROCK_SLOT).then_some(45)
        }
        ContainerName::Cursor => None,
        ContainerName::CraftingInput => {
            if is_player_screen {
                if slot_id < 4 {
                    Some(1 + slot_id as usize)
                } else if (28..32).contains(&slot_id) {
                    Some(1 + (slot_id - 28) as usize)
                } else {
                    None
                }
            } else if screen_handler.window_type()
                == Some(pumpkin_data::screen::WindowType::Crafting)
            {
                if slot_id < 9 {
                    Some(1 + slot_id as usize)
                } else if (32..41).contains(&slot_id) {
                    Some(1 + (slot_id - 32) as usize)
                } else {
                    None
                }
            } else {
                None
            }
        }
        ContainerName::CraftingOutputPreview | ContainerName::CreatedOutput => {
            if is_player_screen {
                Some(0)
            } else if let Some(window_type) = screen_handler.window_type() {
                match window_type {
                    pumpkin_data::screen::WindowType::Crafting => Some(0),
                    pumpkin_data::screen::WindowType::Stonecutter => Some(1),
                    pumpkin_data::screen::WindowType::Anvil
                    | pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
                    | pumpkin_data::screen::WindowType::Grindstone
                    | pumpkin_data::screen::WindowType::Merchant
                    | pumpkin_data::screen::WindowType::CartographyTable => Some(2),
                    pumpkin_data::screen::WindowType::Loom
                    | pumpkin_data::screen::WindowType::Smithing => Some(3),
                    _ => None,
                }
            } else {
                None
            }
        }
        ContainerName::AnvilInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Anvil)
        )
        .then_some(0),
        ContainerName::AnvilMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Anvil)
        )
        .then_some(1),
        ContainerName::AnvilResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Anvil)
        )
        .then_some(2),
        ContainerName::BeaconPayment => (slot_id == 0
            && matches!(
                screen_handler.window_type(),
                Some(pumpkin_data::screen::WindowType::Beacon)
            ))
        .then_some(0),
        ContainerName::BrewingStandResult => (matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::BrewingStand)
        ) && slot_id < 3)
            .then_some(slot_id as usize),
        ContainerName::BrewingStandInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::BrewingStand)
        )
        .then_some(3),
        ContainerName::BrewingStandFuel => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::BrewingStand)
        )
        .then_some(4),
        ContainerName::FurnaceIngredient
        | ContainerName::BlastFurnaceIngredient
        | ContainerName::SmokerIngredient => matches!(
            screen_handler.window_type(),
            Some(
                pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
            )
        )
        .then_some(0),
        ContainerName::FurnaceFuel => matches!(
            screen_handler.window_type(),
            Some(
                pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
            )
        )
        .then_some(1),
        ContainerName::FurnaceResult => matches!(
            screen_handler.window_type(),
            Some(
                pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
            )
        )
        .then_some(2),
        ContainerName::EnchantingInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Enchantment)
        )
        .then_some(0),
        ContainerName::EnchantingMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Enchantment)
        )
        .then_some(1),
        ContainerName::GrindstoneInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Grindstone)
        )
        .then_some(0),
        ContainerName::GrindstoneAdditional => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Grindstone)
        )
        .then_some(1),
        ContainerName::GrindstoneResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Grindstone)
        )
        .then_some(2),
        ContainerName::LoomInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(0),
        ContainerName::LoomDye => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(1),
        ContainerName::LoomMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(2),
        ContainerName::LoomResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(3),
        ContainerName::StonecutterInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Stonecutter)
        )
        .then_some(0),
        ContainerName::StonecutterResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Stonecutter)
        )
        .then_some(1),
        ContainerName::CartographyInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::CartographyTable)
        )
        .then_some(0),
        ContainerName::CartographyAdditional => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::CartographyTable)
        )
        .then_some(1),
        ContainerName::CartographyResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::CartographyTable)
        )
        .then_some(2),
        ContainerName::SmithingTableTemplate => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(0),
        ContainerName::SmithingTableInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(1),
        ContainerName::SmithingTableMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(2),
        ContainerName::SmithingTableResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(3),
        ContainerName::TradeIngredient1 | ContainerName::Trade2Ingredient1 => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Merchant)
        )
        .then_some(0),
        ContainerName::TradeIngredient2 | ContainerName::Trade2Ingredient2 => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Merchant)
        )
        .then_some(1),
        ContainerName::TradeResultPreview | ContainerName::Trade2ResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Merchant)
        )
        .then_some(2),
        _ => ((slot_id as usize) < container_slots).then_some(slot_id as usize),
    }
}

pub(crate) struct SlotUpdate {
    pub(crate) container_name: FullContainerName,
    pub(crate) slot_id: u8,
    pub(crate) count: u8,
    pub(crate) stack_id: VarInt,
}

pub(crate) fn record_update(
    updates: &mut Vec<SlotUpdate>,
    container_name: FullContainerName,
    slot_id: u8,
    stack: &ItemStack,
) {
    let count = stack.item_count;
    let stack_id = if stack.is_empty() {
        VarInt(0)
    } else {
        VarInt(stack.uid.get())
    };
    if let Some(existing) = updates
        .iter_mut()
        .find(|u| u.container_name == container_name && u.slot_id == slot_id)
    {
        existing.count = count;
        existing.stack_id = stack_id;
    } else {
        updates.push(SlotUpdate {
            container_name,
            slot_id,
            count,
            stack_id,
        });
    }
}

fn get_slot_stack(
    screen_handler: &dyn ScreenHandler,
    slot_info: &pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo,
    created_item: Option<&ItemStack>,
) -> ItemStack {
    if let (ContainerName::CreatedOutput, Some(stack)) =
        (slot_info.container_name.container_name, created_item)
    {
        return stack.clone();
    }
    if slot_info.container_name.container_name == ContainerName::Cursor {
        return screen_handler
            .get_behaviour()
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
    }
    map_bedrock_container_slot(
        screen_handler,
        slot_info.container_name.container_name,
        slot_info.slot_id,
    )
    .map_or_else(
        || ItemStack::EMPTY.clone(),
        |screen_slot| screen_handler.get_behaviour().slots[screen_slot].get_cloned_stack(),
    )
}

#[allow(clippy::unreachable)]
fn update_slot_stack(
    player: &Player,
    screen_handler: &mut dyn ScreenHandler,
    slot_info: &pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo,
    new_stack: ItemStack,
) {
    if slot_info.container_name.container_name == ContainerName::Cursor {
        let mut cursor_lock = screen_handler
            .get_behaviour()
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *cursor_lock = new_stack;
        return;
    }
    if let Some(screen_slot) = map_bedrock_container_slot(
        screen_handler,
        slot_info.container_name.container_name,
        slot_info.slot_id,
    ) {
        let is_player_screen = screen_handler.window_type().is_none();
        if is_player_screen {
            let current_stack =
                screen_handler.get_behaviour().slots[screen_slot].get_cloned_stack();
            if !current_stack.are_items_and_components_equal(&new_stack) {
                player.sync_screen_slot_equipment(screen_slot, &new_stack);
            }
        }

        screen_handler.get_behaviour().slots[screen_slot].set_stack(new_stack.clone());
        screen_handler.set_received_stack(screen_slot, new_stack);
    }
}

fn get_output_screen_slot(
    screen_handler: &dyn ScreenHandler,
    source: &ItemStackRequestSlotInfo,
) -> Option<usize> {
    match source.container_name.container_name {
        ContainerName::CreatedOutput | ContainerName::CraftingOutputPreview => {
            map_bedrock_container_slot(
                screen_handler,
                source.container_name.container_name,
                source.slot_id,
            )
        }
        ContainerName::AnvilResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Anvil)).then_some(2)
        }
        ContainerName::GrindstoneResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Grindstone)).then_some(2)
        }
        ContainerName::StonecutterResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Stonecutter)).then_some(1)
        }
        ContainerName::LoomResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Loom)).then_some(3)
        }
        ContainerName::SmithingTableResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Smithing)).then_some(3)
        }
        ContainerName::CartographyResultPreview => {
            (screen_handler.window_type() == Some(WindowType::CartographyTable)).then_some(2)
        }
        ContainerName::FurnaceResult => matches!(
            screen_handler.window_type(),
            Some(WindowType::Furnace | WindowType::BlastFurnace | WindowType::Smoker)
        )
        .then_some(2),
        ContainerName::TradeResultPreview | ContainerName::Trade2ResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Merchant)).then_some(2)
        }
        ContainerName::BrewingStandResult => {
            (matches!(screen_handler.window_type(), Some(WindowType::BrewingStand))
                && source.slot_id < 3)
                .then_some(source.slot_id as usize)
        }
        _ => None,
    }
}

fn record_preview_update(
    updates: &mut Vec<SlotUpdate>,
    container_name: ContainerName,
    screen_slot: u8,
    stack: &ItemStack,
) {
    for slot_id in [0, screen_slot, 50] {
        record_update(
            updates,
            FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack,
        );
    }
}

#[allow(clippy::too_many_lines)]
fn record_specialized_container_input_updates(
    screen_handler: &dyn ScreenHandler,
    updates: &mut Vec<SlotUpdate>,
) {
    let Some(window_type) = screen_handler.window_type() else {
        return;
    };
    match window_type {
        WindowType::Anvil => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            for slot_id in [0, 1] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::AnvilInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::AnvilMaterial,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
            }
        }
        WindowType::Grindstone => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            for slot_id in [0, 1] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::GrindstoneInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::GrindstoneAdditional,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
            }
        }
        WindowType::Stonecutter => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            record_update(
                updates,
                FullContainerName {
                    container_name: ContainerName::StonecutterInput,
                    dynamic_id: None,
                },
                0,
                &slot0,
            );
        }
        WindowType::Loom => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            let slot2 = screen_handler.get_behaviour().slots[2].get_cloned_stack();
            for slot_id in [0, 1, 2] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::LoomInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::LoomDye,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::LoomMaterial,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot2,
                );
            }
        }
        WindowType::Smithing => {
            for index in 0..3 {
                let stack = screen_handler.get_behaviour().slots[index].get_cloned_stack();
                record_smithing_slot(updates, index, &stack);
            }
        }
        WindowType::CartographyTable => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            for slot_id in [0, 1] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::CartographyInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::CartographyAdditional,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
            }
        }
        WindowType::Merchant => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            record_update(
                updates,
                FullContainerName {
                    container_name: ContainerName::Trade2Ingredient1,
                    dynamic_id: None,
                },
                4,
                &slot0,
            );
            record_update(
                updates,
                FullContainerName {
                    container_name: ContainerName::Trade2Ingredient2,
                    dynamic_id: None,
                },
                5,
                &slot1,
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_lines)]
fn refresh_specialized_screen_results(
    player: &Player,
    screen_handler: &mut dyn ScreenHandler,
    filter_strings: &[String],
    updates: &mut Vec<SlotUpdate>,
) {
    let Some(window_type) = screen_handler.window_type() else {
        return;
    };
    match window_type {
        WindowType::Anvil => {
            if let Some(anvil) = screen_handler
                .as_any_mut()
                .downcast_mut::<AnvilScreenHandler>()
            {
                let has_infinite = player.has_infinite_materials();
                if let Some(name) = filter_strings.first() {
                    anvil.set_item_name(name, has_infinite);
                } else {
                    anvil.create_result(has_infinite);
                }
                let result_stack = anvil.inventory.get_stack(2);
                record_preview_update(updates, ContainerName::AnvilResultPreview, 2, &result_stack);
            }
        }
        WindowType::Grindstone => {
            if let Some(grindstone) = screen_handler
                .as_any_mut()
                .downcast_mut::<GrindstoneScreenHandler>()
            {
                grindstone.create_result();
                let result_stack = grindstone.inventory.get_stack(2);
                record_preview_update(
                    updates,
                    ContainerName::GrindstoneResultPreview,
                    2,
                    &result_stack,
                );
            }
        }
        WindowType::Stonecutter => {
            if let Some(stonecutter) = screen_handler
                .as_any_mut()
                .downcast_mut::<StonecutterScreenHandler>()
            {
                stonecutter.update_output();
                let result_stack = stonecutter.output_inventory.get_stack(0);
                record_preview_update(
                    updates,
                    ContainerName::StonecutterResultPreview,
                    1,
                    &result_stack,
                );
            }
        }
        WindowType::Loom => {
            if let Some(loom) = screen_handler
                .as_any_mut()
                .downcast_mut::<LoomScreenHandler>()
            {
                loom.slots_changed();
                let result_stack = loom.output_inventory.get_stack(0);
                record_preview_update(updates, ContainerName::LoomResultPreview, 3, &result_stack);
            }
        }
        WindowType::Smithing => {
            if let Some(smithing) = screen_handler
                .as_any_mut()
                .downcast_mut::<SmithingTableScreenHandler>()
            {
                smithing.update_output();
                let result_stack = smithing.output_inventory.get_stack(0);
                record_smithing_slot(updates, 3, &result_stack);
            }
        }
        WindowType::CartographyTable => {
            if let Some(cartography) = screen_handler
                .as_any_mut()
                .downcast_mut::<CartographyTableScreenHandler>()
            {
                cartography.slots_changed();
                let result_stack = cartography.output_inventory.get_stack(0);
                record_preview_update(
                    updates,
                    ContainerName::CartographyResultPreview,
                    2,
                    &result_stack,
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;
    use pumpkin_inventory::{
        SimpleInventory, build_equipment_slots,
        crafting::crafting_screen_handler::CraftingTableScreenHandler,
        entity_equipment::EntityEquipment,
    };
    use std::sync::Mutex;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn repeated_craft_stops_at_cancelled_preview() -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            entity::ai::test_support,
            plugin::{BoxFuture, EventPriority, EventRwHandler},
        };
        use pumpkin_data::dimension::Dimension;
        use std::sync::atomic::AtomicUsize;

        struct CancelSecond(AtomicUsize);
        impl EventRwHandler<PrepareItemCraftEvent> for CancelSecond {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PrepareItemCraftEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    assert!(event.player.player_screen_handler.try_lock().is_ok());
                    assert_eq!(event.matrix.len(), 4);
                    assert!(
                        event
                            .result
                            .as_ref()
                            .is_some_and(|s| s.item == &Item::OAK_PLANKS)
                    );
                    event.cancelled = self.0.fetch_add(1, Ordering::Relaxed) == 1;
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
        let current = player
            .current_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        {
            let mut handler = current.lock().unwrap_or_else(PoisonError::into_inner);
            handler.get_behaviour().slots[1].set_stack(ItemStack::new(2, &Item::OAK_LOG));
            handler.send_content_updates();
        };
        let listener = Arc::new(CancelSecond(AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        let slot = |container_name| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id: 0,
            stack_id: 0,
        };
        let request = |repetitions| ItemStackRequest {
            request_id: VarInt(1),
            actions: vec![
                A::CraftRecipe {
                    recipe_id: VarUInt(1),
                    repetitions,
                },
                A::Consume {
                    count: repetitions,
                    source: slot(ContainerName::CraftingInput),
                },
                A::Take {
                    count: 4 * repetitions,
                    source: slot(ContainerName::CreatedOutput),
                    destination: slot(ContainerName::HotBar),
                },
            ],
            filter_strings: Vec::new(),
            filter_cause: 0,
        };
        let take = |n| {
            prepare_request(
                &player,
                &server,
                &current,
                player.active_view_id(),
                request(n),
            )
        };
        let response = take(2).ok_or("first craft should be delivered")?;
        let hotbar = response
            .containers
            .iter()
            .find(|info| info.full_container_name.container_name == ContainerName::HotBar)
            .ok_or("missing hotbar correction")?;
        assert_eq!(hotbar.slots[0].amount, 4);
        assert!(take(1).is_none());
        assert_eq!(listener.0.load(Ordering::Relaxed), 2);
        {
            let handler = current.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(handler.get_behaviour().slots[0].get_stack().is_empty());
            assert_eq!(handler.get_behaviour().slots[1].get_stack().item_count, 1);
            assert_eq!(handler.get_behaviour().slots[36].get_stack().item_count, 4);
        };
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn crafting_table_maps_bedrock_player_inventory_after_its_ten_slots() {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));
        let handler = CraftingTableScreenHandler::new(1, &inventory, None);

        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::Inventory, 26),
            Some(27)
        );
        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::HotBar, 0),
            Some(37)
        );
        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::CraftingInput, 32),
            Some(1)
        );
        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::CraftingInput, 40),
            Some(9)
        );
    }

    #[test]
    fn deposit_only_menu_allows_put_but_rejects_removal_and_swap() {
        use crate::plugin::api::gui::{PluginInventory, PluginScreenHandler};
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;

        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));
        let menu = PluginScreenHandler::new(
            1,
            WindowType::Generic9x1,
            &inventory,
            &Arc::new(PluginInventory::new(9)),
            false,
            true,
        );
        let slot = |container_name| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id: 0,
            stack_id: 0,
        };
        assert!(touches_restricted_slot(
            &menu,
            &A::CraftRecipe {
                recipe_id: VarUInt(1),
                repetitions: 1
            }
        ));
        let top = || slot(ContainerName::LevelEntity);
        let bottom = || slot(ContainerName::HotBar);
        assert!(!touches_restricted_slot(
            &menu,
            &A::Place {
                count: 1,
                source: bottom(),
                destination: top(),
            }
        ));
        assert!(touches_restricted_slot(
            &menu,
            &A::Take {
                count: 1,
                source: top(),
                destination: bottom(),
            }
        ));
        assert!(touches_restricted_slot(
            &menu,
            &A::Swap {
                slot1: bottom(),
                slot2: top()
            }
        ));
        assert!(touches_restricted_slot(
            &menu,
            &A::Destroy {
                count: 1,
                source: top()
            }
        ));
    }

    #[test]
    fn bedrock_plugin_gui_targets_every_container_slot() {
        use crate::plugin::api::gui::{PluginInventory, PluginScreenHandler};
        use pumpkin_inventory::screen_handler::SlotRule;
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;

        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));
        let mut menu = PluginScreenHandler::new(
            1,
            WindowType::Generic9x1,
            &inventory,
            &Arc::new(PluginInventory::new(9)),
            false,
            false,
        );
        menu.get_behaviour_mut().slot_rules.resize(9, None);
        menu.get_behaviour_mut().slot_rules[4] = Some(SlotRule {
            take: false,
            put: false,
            button: Some(42),
            return_on_close: false,
        });
        let slot = |container_name, slot_id| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack_id: 0,
        };
        let button_slot = || slot(ContainerName::LevelEntity, 4);
        let cursor = || slot(ContainerName::Cursor, 0);
        let hotbar = || slot(ContainerName::HotBar, 0);

        assert_eq!(
            bedrock_plugin_gui_targets(
                &menu,
                &[A::Take {
                    count: 1,
                    source: button_slot(),
                    destination: cursor(),
                }]
            ),
            vec![(Some(4), ClickType::Left, InventoryAction::Pickup)]
        );
        assert_eq!(
            bedrock_plugin_gui_targets(
                &menu,
                &[
                    A::Take {
                        count: 1,
                        source: hotbar(),
                        destination: cursor(),
                    },
                    A::Place {
                        count: 1,
                        source: cursor(),
                        destination: button_slot(),
                    },
                ]
            ),
            vec![(Some(4), ClickType::Left, InventoryAction::Place)]
        );
        assert_eq!(
            bedrock_plugin_gui_targets(
                &menu,
                &[A::Drop {
                    count: 1,
                    source: cursor(),
                    randomly: false,
                }]
            ),
            vec![(None, ClickType::Drop, InventoryAction::Drop)]
        );
        let place = |slot_id| A::Place {
            count: 1,
            source: cursor(),
            destination: slot(ContainerName::LevelEntity, slot_id),
        };
        assert_eq!(
            bedrock_plugin_gui_targets(&menu, &[place(2), place(4), place(2)]),
            vec![
                (Some(2), ClickType::Left, InventoryAction::Place),
                (Some(4), ClickType::Left, InventoryAction::Place),
            ]
        );
        assert_eq!(
            map_bedrock_container_slot(&menu, ContainerName::HotBar, 9),
            None
        );
        assert!(touches_restricted_slot(
            &menu,
            &A::Take {
                count: 1,
                source: button_slot(),
                destination: hotbar(),
            }
        ));
    }

    #[test]
    fn beacon_payment_slot_rejects_stacked_transfers() {
        use crate::block::entities::beacon::BeaconBlockEntity;
        use pumpkin_inventory::beacon_screen_handler::create_beacon_handler;
        use pumpkin_util::math::position::BlockPos;

        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));
        let beacon = Arc::new(BeaconBlockEntity::new(BlockPos::ZERO));
        let menu = create_beacon_handler(1, &inventory, beacon);
        let payment = map_bedrock_container_slot(&menu, ContainerName::BeaconPayment, 0).unwrap();
        assert!(can_insert_stack(
            &menu,
            payment,
            &ItemStack::new(1, &Item::EMERALD)
        ));
        let stack = ItemStack::new(2, &Item::EMERALD);
        assert!(!can_insert_stack(&menu, payment, &stack));
        let hotbar = map_bedrock_container_slot(&menu, ContainerName::HotBar, 0).unwrap();
        assert!(can_insert_stack(&menu, hotbar, &stack));
    }

    #[test]
    fn item_stack_response_uses_the_authoritative_stack_id() {
        let stack = ItemStack::new(3, &Item::SPRUCE_DOOR);
        let container = FullContainerName {
            container_name: ContainerName::Cursor,
            dynamic_id: None,
        };
        let mut updates = Vec::new();

        record_update(&mut updates, container.clone(), 0, &stack);
        assert_eq!(updates[0].count, 3);
        assert_eq!(updates[0].stack_id, VarInt(stack.uid.get()));

        record_update(&mut updates, container, 0, ItemStack::EMPTY);
        assert_eq!(updates[0].count, 0);
        assert_eq!(updates[0].stack_id, VarInt(0));
    }

    #[tokio::test]
    async fn specialized_containers_map_output_slots_correctly() {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));

        let make_slot = |container_name: ContainerName, slot_id: u8| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack_id: 0,
        };

        // Stonecutter
        let stonecutter = StonecutterScreenHandler::new(1, &inventory, None);
        assert_eq!(
            get_output_screen_slot(
                &stonecutter,
                &make_slot(ContainerName::StonecutterResultPreview, 0)
            ),
            Some(1)
        );
        assert_eq!(
            get_output_screen_slot(&stonecutter, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(1)
        );
        assert_eq!(
            get_output_screen_slot(&stonecutter, &make_slot(ContainerName::StonecutterInput, 0)),
            None
        );

        // Anvil
        let anvil_inv = Arc::new(SimpleInventory::new(3));
        let anvil = AnvilScreenHandler::new(1, &inventory, anvil_inv);
        assert_eq!(
            get_output_screen_slot(&anvil, &make_slot(ContainerName::AnvilResultPreview, 0)),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&anvil, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&anvil, &make_slot(ContainerName::AnvilInput, 0)),
            None
        );

        // Grindstone
        let grindstone_inv = Arc::new(SimpleInventory::new(3));
        let grindstone = GrindstoneScreenHandler::new(1, &inventory, grindstone_inv);
        assert_eq!(
            get_output_screen_slot(
                &grindstone,
                &make_slot(ContainerName::GrindstoneResultPreview, 0)
            ),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&grindstone, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );

        // Loom
        let loom = LoomScreenHandler::new(1, &inventory);
        assert_eq!(
            get_output_screen_slot(&loom, &make_slot(ContainerName::LoomResultPreview, 0)),
            Some(3)
        );
        assert_eq!(
            get_output_screen_slot(&loom, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(3)
        );

        // Smithing Table
        let smithing = SmithingTableScreenHandler::new(1, &inventory, None);
        assert_eq!(
            get_output_screen_slot(
                &smithing,
                &make_slot(ContainerName::SmithingTableResultPreview, 0)
            ),
            Some(3)
        );
        assert_eq!(
            get_output_screen_slot(&smithing, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(3)
        );

        // Cartography Table
        let cartography = CartographyTableScreenHandler::new(1, &inventory);
        assert_eq!(
            get_output_screen_slot(
                &cartography,
                &make_slot(ContainerName::CartographyResultPreview, 0)
            ),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&cartography, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );
    }
}
