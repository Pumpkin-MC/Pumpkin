use crate::entity::player::ScreenOwner;

#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_data::screen::WindowType;
use pumpkin_inventory::mount_screen_handler::MountScreenHandler;
use pumpkin_inventory::{
    anvil::anvil_screen_handler::AnvilScreenHandler, beacon_screen_handler::BeaconScreenHandler,
    cartography_table_screen_handler::CartographyTableScreenHandler,
    grindstone_screen_handler::GrindstoneScreenHandler, loom_screen_handler::LoomScreenHandler,
    smithing_table_screen_handler::SmithingTableScreenHandler,
    stonecutter_screen_handler::StonecutterScreenHandler,
};
use pumpkin_protocol::bedrock::client::item_stack_response::{
    CItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponseInfo,
    ItemStackResponseSlotInfo,
};
use pumpkin_protocol::bedrock::server::item_stack_request::{
    ItemStackRequestSlotInfo, SItemStackRequest,
};

pub(super) enum StackResponseDelivery {
    Current,
    ResyncNow,
    ResyncScheduled,
}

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
        if current.is_empty() || !current.are_items_and_components_equal(output_stack) {
            break;
        }
        output_slot.on_take_item(player, output_stack);
        crafted += 1;
    }
    crafted
}

impl BedrockClient {
    pub fn handle_item_stack_request(&self, player: &Arc<Player>, packet: SItemStackRequest) {
        self.handle_item_stack_request_for_owner(player, packet, &player.screen_owner());
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn handle_item_stack_request_for_owner(
        &self,
        player: &Arc<Player>,
        packet: SItemStackRequest,
        owner: &ScreenOwner,
    ) {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction;

        let (
            responses,
            inventory_updated,
            recover_partial_request,
            sync,
            screen,
            epoch,
            effects,
            affected_slots,
            equipment_before,
            equipment_committed,
        ) = {
            let Some((active, mut screen_handler)) = player
                .lock_screen_action(owner)
                .filter(|(_, handler)| !player.is_spectator() && handler.can_use(player.as_ref()))
            else {
                self.try_enqueue_client_packet(&CItemStackResponse {
                    responses: packet
                        .requests
                        .into_iter()
                        .map(|request| ItemStackResponseInfo {
                            result: 1,
                            client_request_id: request.request_id,
                            containers: Vec::new(),
                        })
                        .collect(),
                });
                resync_stack_request_screens(player);
                return;
            };
            let current_screen_handler = owner.handler.clone();
            drop(active);
            let inventory = player.inventory();
            let physical_inventory: Arc<dyn pumpkin_inventory::inventory::Inventory> =
                inventory.clone();
            let equipment_slots =
                Player::SCREEN_EQUIPMENT.map(|slot| inventory.equipment_slot_index(&slot));
            let equipment_before = player.screen_equipment();
            let mut equipment_committed = equipment_before.clone();
            let previous_sync = screen_handler.get_behaviour_mut().defer_updates();
            let mut responses = Vec::with_capacity(packet.requests.len());
            let mut pending_slots = Vec::with_capacity(packet.requests.len());

            let mut recover_partial_request = false;
            for mut request in packet.requests {
                let request_epoch = screen_handler.get_behaviour().sync_epoch();
                let mut created_item: Option<ItemStack> = None;
                let mut crafting_inputs_consumed = false;
                let mut updates = Vec::new();
                let mut result = 0u8; // 0 = Success, 1 = Error

                if request
                    .actions
                    .iter()
                    .any(|action| touches_unroutable_slot(&*screen_handler, action))
                {
                    tracing::debug!("Item stack request targets a slot outside the open screen");
                    result = 1;
                    request.actions.clear();
                }

                for action in request.actions {
                    if screen_handler.get_behaviour().vehicle_slot_count() != 0
                        && let Some(committed) = handle_vehicle_action(
                            &mut *screen_handler,
                            player,
                            &action,
                            &mut updates,
                        )
                    {
                        if !committed {
                            result = 1;
                            recover_partial_request = true;
                            break;
                        }
                        continue;
                    }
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
                                        ItemStack::static_new_java(1, mapping.java_item)
                                            .get_max_stack_size();
                                    let count = ((max_stack as u16) * (repetitions as u16))
                                        .min(u8::MAX as u16)
                                        as u8;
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
                            if source.container_name.container_name
                                == destination.container_name.container_name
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
                                let mut dest_stack = get_slot_stack(
                                    &*screen_handler,
                                    &destination,
                                    created_item.as_ref(),
                                );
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
                                    tracing::debug!(
                                        "Destination stack is not compatible with source stack"
                                    );
                                    result = 1;
                                    break;
                                }

                                if let Some(dest_screen_slot) = map_bedrock_container_slot(
                                    &*screen_handler,
                                    destination.container_name.container_name,
                                    destination.slot_id,
                                ) && !can_insert_stack(
                                    &*screen_handler,
                                    dest_screen_slot,
                                    &dest_stack,
                                ) {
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

                                    update_slot_stack(handler, &destination, dest_stack.clone());
                                    for (container_name, slot_id, screen_slot) in [
                                        (ContainerName::Trade2Ingredient1, 4, 0),
                                        (ContainerName::Trade2Ingredient2, 5, 1),
                                        (ContainerName::Trade2ResultPreview, 50, 2),
                                    ] {
                                        let stack = handler.get_behaviour().slots[screen_slot]
                                            .get_cloned_stack();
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

                                if let Some(out_slot) =
                                    get_output_screen_slot(&*screen_handler, &source)
                                    && !crafting_inputs_consumed
                                {
                                    let slot =
                                        screen_handler.get_behaviour().slots[out_slot].clone();
                                    if !slot.can_take_items(player.as_ref()) {
                                        result = 1;
                                        break;
                                    }
                                    slot.on_take_item(player.as_ref(), &source_stack);
                                    record_specialized_container_input_updates(
                                        &*screen_handler,
                                        &mut updates,
                                    );
                                }

                                source_stack.decrement(count);
                                if source.container_name.container_name
                                    == ContainerName::CreatedOutput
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

                                update_slot_stack(
                                    &mut *screen_handler,
                                    &source,
                                    source_stack.clone(),
                                );
                                update_slot_stack(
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

                            let stack1 =
                                get_slot_stack(&*screen_handler, &slot1, created_item.as_ref());
                            let stack2 =
                                get_slot_stack(&*screen_handler, &slot2, created_item.as_ref());

                            if !can_swap_into(player, &*screen_handler, &slot1, &stack2)
                                || !can_swap_into(player, &*screen_handler, &slot2, &stack1)
                            {
                                result = 1;
                                break;
                            }

                            update_slot_stack(&mut *screen_handler, &slot1, stack2.clone());
                            update_slot_stack(&mut *screen_handler, &slot2, stack1.clone());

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
                            if let Some(out_slot) =
                                get_output_screen_slot(&*screen_handler, &source)
                                && !crafting_inputs_consumed
                            {
                                let slot = screen_handler.get_behaviour().slots[out_slot].clone();
                                if !slot.can_take_items(player.as_ref()) {
                                    result = 1;
                                    break;
                                }
                                slot.on_take_item(player.as_ref(), &source_stack);
                                record_specialized_container_input_updates(
                                    &*screen_handler,
                                    &mut updates,
                                );
                            }
                            let count = count.min(source_stack.item_count);
                            if count > 0 {
                                let dropped_stack = source_stack.copy_with_count(count);
                                screen_handler.get_behaviour_mut().drop_item(
                                    player.as_ref(),
                                    dropped_stack,
                                    true,
                                );

                                source_stack.decrement(count);
                                let source_stack = if source_stack.is_empty() {
                                    ItemStack::EMPTY.clone()
                                } else {
                                    source_stack
                                };

                                update_slot_stack(
                                    &mut *screen_handler,
                                    &source,
                                    source_stack.clone(),
                                );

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
                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Merchant)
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
                                && source.container_name.container_name
                                    == ContainerName::CraftingInput
                            {
                                let source_stack = get_slot_stack(
                                    &*screen_handler,
                                    &source,
                                    created_item.as_ref(),
                                );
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

                                update_slot_stack(
                                    &mut *screen_handler,
                                    &source,
                                    source_stack.clone(),
                                );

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
                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Merchant)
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
                                    let stack = handler.get_behaviour().slots[screen_slot]
                                        .get_cloned_stack();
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
                                let available = handler.get_available_recipes(&input_stack);
                                let server = player.world().server.upgrade();
                                let recipe_idx =
                                    crate::net::bedrock::recipe::stonecutter_output_for_recipe_id(
                                        server.as_deref().map(|s| s.recipe_manager.as_ref()),
                                        recipe_id.0,
                                    )
                                    .and_then(|(out_id, out_aux)| {
                                        available.iter().position(|r| {
                                            let item_id = r
                                                .result_id
                                                .strip_prefix("minecraft:")
                                                .unwrap_or(&r.result_id);
                                            pumpkin_data::item::Item::from_registry_key(item_id)
                                                .and_then(|item| {
                                                    pumpkin_data::item::JavaToBedrockItemMapping::from_java_item_id(
                                                        item.id,
                                                    )
                                                })
                                                .is_some_and(|m| {
                                                    m.bedrock_item.id == out_id
                                                        && m.bedrock_data == out_aux
                                                })
                                        })
                                    })
                                    .or_else(|| {
                                        ((recipe_id.0 as usize) < available.len())
                                            .then_some(recipe_id.0 as usize)
                                    });

                                let Some(idx) = recipe_idx else {
                                    result = 1;
                                    break;
                                };

                                handler.set_selected_recipe(idx as u8);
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
                                total_crafted.item_count =
                                    total_crafted.item_count.saturating_mul(crafted);
                                created_item = Some(total_crafted);
                                crafting_inputs_consumed = true;

                                record_specialized_container_input_updates(
                                    &*screen_handler,
                                    &mut updates,
                                );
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
                                    let lapis_item =
                                        screen_handler.get_behaviour().slots[1].get_cloned_stack();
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

                            if repetitions > 0 {
                                screen_handler.update_to_client();

                                let is_player = screen_handler.window_type().is_none();
                                let grid_size = if is_player { 4 } else { 9 };
                                let bedrock_grid_start = if is_player { 28 } else { 32 };
                                for i in 0..grid_size {
                                    let grid_slot_index = 1 + i;
                                    let grid_slot = screen_handler.get_behaviour().slots
                                        [grid_slot_index]
                                        .clone();
                                    let grid_stack = grid_slot.get_cloned_stack();
                                    tracing::info!(
                                        "Crafting Grid slot {i} (slot index {grid_slot_index}): Item ID: {}, Count: {}",
                                        grid_stack.item.id,
                                        grid_stack.item_count
                                    );
                                }

                                let output_slot = screen_handler.get_behaviour().slots[0].clone();
                                let output_stack = output_slot.get_cloned_stack();

                                if output_stack.is_empty()
                                    || repetitions > output_slot.get_max_item_count()
                                {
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
                                total_crafted.item_count =
                                    total_crafted.item_count.saturating_mul(crafted);
                                created_item = Some(total_crafted);
                                crafting_inputs_consumed = true;

                                // Record updates for all grid slots so Bedrock client is notified of consumed ingredients!
                                let is_player = screen_handler.window_type().is_none();
                                let grid_size = if is_player { 4 } else { 9 };
                                for i in 0..grid_size {
                                    let grid_slot_index = 1 + i;
                                    let grid_slot = screen_handler.get_behaviour().slots
                                        [grid_slot_index]
                                        .clone();
                                    let grid_stack = grid_slot.get_cloned_stack();
                                    record_update(
                                        &mut updates,
                                        FullContainerName {
                                            container_name: ContainerName::CraftingInput,
                                            dynamic_id: None,
                                        },
                                        (bedrock_grid_start + i) as u8,
                                        &grid_stack,
                                    );
                                }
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
                                let payment_stack =
                                    beacon_handler.get_behaviour().slots[0].get_stack();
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
                            {
                                let current_stack = screen_handler.get_behaviour().slots
                                    [screen_slot]
                                    .get_cloned_stack();
                                record_physical_read(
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
                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Anvil)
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
                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Loom)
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

                if result == 0 {
                    refresh_specialized_screen_results(
                        player.as_ref(),
                        &mut *screen_handler,
                        &request.filter_strings,
                        &mut updates,
                    );
                }

                let mut equipment_writes = [None; Player::SCREEN_EQUIPMENT.len()];
                for update in &updates {
                    let Some((order, written)) = &update.committed else {
                        continue;
                    };
                    if update.container_name.container_name == ContainerName::Cursor {
                        continue;
                    }
                    let Some(slot) = map_bedrock_container_slot(
                        &*screen_handler,
                        update.container_name.container_name,
                        update.slot_id,
                    )
                    .and_then(|index| screen_handler.get_behaviour().slots.get(index)) else {
                        continue;
                    };
                    if Arc::ptr_eq(&slot.get_inventory(), &physical_inventory)
                        && let Some(index) = equipment_slots
                            .iter()
                            .position(|physical| *physical == Some(slot.get_index()))
                        && equipment_writes[index].is_none_or(|previous| previous < *order)
                    {
                        equipment_writes[index] = Some(*order);
                        equipment_committed[index] = written.clone();
                    }
                }

                let mut container_infos = Vec::new();
                let mut physical = Vec::new();
                for update in updates {
                    let name = update.container_name.container_name;
                    let recorded = if result == 0 {
                        Some((update.write_order, update.expected))
                    } else {
                        update.committed
                    };
                    if let Some((order, expected)) = recorded
                        && (name == ContainerName::Cursor
                            || map_bedrock_container_slot(&*screen_handler, name, update.slot_id)
                                .is_some())
                    {
                        physical.push((
                            order,
                            ItemStackRequestSlotInfo {
                                container_name: update.container_name.clone(),
                                slot_id: update.slot_id,
                                stack_id: update.stack_id.0,
                            },
                            expected,
                        ));
                    }
                    if result == 0 {
                        let container_info = container_infos.iter_mut().find(
                            |info: &&mut ItemStackResponseContainerInfo| {
                                info.full_container_name == update.container_name
                            },
                        );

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

                // A failed acknowledgement cannot describe writes already made by
                // its earlier actions. Reconcile the client from the live menu.
                // Slot and cursor writes must advance the sync epoch for this check.
                recover_partial_request |=
                    result != 0 && screen_handler.get_behaviour().sync_epoch() != request_epoch;
                physical.sort_unstable_by_key(|(order, _, _)| *order);
                pending_slots.push(
                    physical
                        .into_iter()
                        .map(|(_, slot, expected)| (slot, expected))
                        .collect(),
                );
                responses.push(ItemStackResponseInfo {
                    result,
                    client_request_id: request.request_id,
                    containers: container_infos,
                });
            }

            if !recover_partial_request {
                screen_handler.send_content_updates();
            }

            // Collect inventory updates if we modified player inventory
            let mut inventory_updated = recover_partial_request;
            for response in &responses {
                if response.result == 0 {
                    for info in &response.containers {
                        if info.full_container_name.container_name == ContainerName::Inventory
                            || info.full_container_name.container_name
                                == ContainerName::CombinedHotBarAndInventory
                            || info.full_container_name.container_name == ContainerName::HotBar
                        {
                            inventory_updated = true;
                        }
                    }
                }
            }

            let sync = screen_handler
                .get_behaviour_mut()
                .finish_deferred_updates(previous_sync);
            let epoch = screen_handler.get_behaviour().sync_epoch();
            let effects = screen_handler.get_behaviour_mut().take_deferred_effects();
            let affected_slots =
                final_acknowledged_slots(&*screen_handler, pending_slots, &mut responses);
            if equipment_slots[0] != inventory.equipment_slot_index(&EquipmentSlot::MAIN_HAND) {
                equipment_committed[0] = equipment_before[0].clone();
            }
            drop(screen_handler);
            (
                responses,
                inventory_updated,
                recover_partial_request,
                sync,
                current_screen_handler,
                epoch,
                effects,
                affected_slots,
                equipment_before,
                equipment_committed,
            )
        };

        let response = CItemStackResponse { responses };
        let delivery = self.enqueue_stack_request_response(
            player,
            &screen,
            &affected_slots,
            &response,
            Some(owner),
        );
        match delivery {
            StackResponseDelivery::ResyncNow => resync_stack_request_screens(player),
            StackResponseDelivery::ResyncScheduled => {}
            StackResponseDelivery::Current if recover_partial_request => {
                // An acknowledgement without slot data can remain valid when its
                // observers change the inventory. Capture recovery after they run.
                player.resync_active_inventory_screen();
            }
            StackResponseDelivery::Current => {
                player.flush_screen_updates(&screen, epoch, sync, true);
            }
        }
        for effect in effects {
            effect.publish(player.as_ref());
        }
        player.publish_committed_screen_equipment(&equipment_before, &equipment_committed);
        if inventory_updated {
            player.update_bedrock_shield_sneaking();
        }
    }

    pub(super) fn enqueue_stack_request_response(
        &self,
        player: &Player,
        screen: &Arc<std::sync::Mutex<dyn ScreenHandler>>,
        slots: &[AcknowledgedSlots],
        response: &CItemStackResponse,
        owner: Option<&ScreenOwner>,
    ) -> StackResponseDelivery {
        let Ok(data) = self.serialize_packet(response) else {
            return StackResponseDelivery::ResyncNow;
        };
        let inventory = player.inventory();
        let physical_inventory: Arc<dyn pumpkin_inventory::inventory::Inventory> =
            inventory.clone();
        let protocol = self
            .protocol_version
            .load(std::sync::atomic::Ordering::Relaxed);
        let protocol = if protocol == 0 {
            pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL
        } else {
            protocol
        };
        let request_ids: rustc_hash::FxHashSet<_> = response
            .responses
            .iter()
            .map(|response| response.client_request_id.0)
            .collect();
        let invalid = std::cell::RefCell::new(None);
        self.try_enqueue_packet_data_projecting(
            data,
            || {
                let (active, mut handler) = if let Some(owner) = owner {
                    let Some((active, handler)) = player.lock_screen_action(owner) else {
                        // Closing the menu invalidates its slot payload, but does not
                        // roll back a transfer committed before the packet observer.
                        invalid.replace(Some((
                            vec![false; response.responses.len()],
                            StackResponseDelivery::ResyncNow,
                        )));
                        return None;
                    };
                    (Some(active), handler)
                } else {
                    (
                        None,
                        screen
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    )
                };
                let AckSlotValidation {
                    physical,
                    mut superseded,
                    needs_shared_sync,
                } = inspect_acknowledged_slots(&*handler, slots, &physical_inventory);
                let inventory_delivery = if physical.is_empty() {
                    None
                } else if owner.is_none() {
                    Some(inventory.lock_for_delivery())
                } else if let Some(delivery) = inventory.try_lock_for_delivery() {
                    Some(delivery)
                } else {
                    // Report committed statuses without an unverified slot payload.
                    handler.get_behaviour_mut().request_full_sync();
                    invalid.replace(Some((superseded, StackResponseDelivery::ResyncScheduled)));
                    return None;
                };
                if let Some(delivery) = inventory_delivery.as_ref() {
                    for (request_index, slot, expected) in physical {
                        superseded[request_index] |= delivery.get(slot).is_none_or(|actual| {
                            actual.uid != expected.uid || !actual.are_equal(expected)
                        });
                    }
                }
                if needs_shared_sync || superseded.iter().any(|changed| *changed) {
                    invalid.replace(Some((superseded, StackResponseDelivery::ResyncNow)));
                    return None;
                }
                Some((active, handler, inventory_delivery))
            },
            |data, primary, keep| {
                if keep.is_some() {
                    Some(data)
                } else if primary {
                    None
                } else {
                    filter_stale_stack_response_extra(data, protocol, &request_ids)
                }
            },
            |_, _, _| {},
        );
        let Some((invalid, delivery)) = invalid.into_inner() else {
            return StackResponseDelivery::Current;
        };
        self.enqueue_stack_request_fallback(response, invalid, protocol);
        delivery
    }

    fn enqueue_stack_request_fallback(
        &self,
        response: &CItemStackResponse,
        invalid: Vec<bool>,
        protocol: u32,
    ) {
        // These are status acknowledgements of already committed actions. Send them
        // through normal protocol translation, and follow with authoritative slots.
        let fallback = CItemStackResponse {
            responses: response
                .responses
                .iter()
                .zip(invalid)
                .map(|(original, changed)| ItemStackResponseInfo {
                    result: if changed { 1 } else { original.result },
                    client_request_id: original.client_request_id,
                    containers: Vec::new(),
                })
                .collect(),
        };
        match self.serialize_packet(&fallback) {
            Ok(data) => {
                let statuses: rustc_hash::FxHashMap<_, _> = fallback
                    .responses
                    .iter()
                    .map(|response| (response.client_request_id.0, response.result))
                    .collect();
                let mut acknowledged = rustc_hash::FxHashSet::default();
                self.try_enqueue_packet_data_projecting(
                    data,
                    || statuses,
                    |data, _, statuses| {
                        // A legacy translator can supply the fallback through an extra.
                        // Accept each expected status only once and reject stale slot data.
                        let mut retained = rustc_hash::FxHashSet::default();
                        let data = filter_stack_response_packet(
                            data,
                            protocol,
                            |request, status, has_containers| {
                                statuses.get(&request).is_none_or(|expected| {
                                    *expected == status
                                        && !has_containers
                                        && !acknowledged.contains(&request)
                                        && retained.insert(request)
                                })
                            },
                        )?;
                        acknowledged.extend(retained);
                        Some(data)
                    },
                    |_, _, _| {},
                );
            }
            Err(err) => {
                tracing::error!(%err, "Failed to serialize Bedrock stack response fallback");
            }
        }
    }
}

fn filter_stale_stack_response_extra(
    data: bytes::Bytes,
    protocol: u32,
    request_ids: &rustc_hash::FxHashSet<i32>,
) -> Option<bytes::Bytes> {
    filter_stack_response_packet(data, protocol, |request, _, _| {
        !request_ids.contains(&request)
    })
}

fn filter_stack_response_packet(
    data: bytes::Bytes,
    protocol: u32,
    mut retain: impl FnMut(i32, u8, bool) -> bool,
) -> Option<bytes::Bytes> {
    use pumpkin_protocol::Packet;

    let Some((id, payload)) = super::super::split_raw_packet(&data) else {
        return Some(data);
    };
    if i32::from(id) != CItemStackResponse::PACKET_ID {
        return Some(data);
    }
    match CItemStackResponse::retain_responses(
        &payload,
        protocol,
        |request, status, has_containers| retain(request.0, status, has_containers),
    ) {
        Ok(Some(std::borrow::Cow::Owned(payload))) => {
            super::super::frame_raw_packet(i32::from(id), &payload)
        }
        Ok(Some(std::borrow::Cow::Borrowed(_))) => Some(data),
        // A malformed extra could overwrite the replacement acknowledgement.
        // Only queue entries whose request IDs could be verified.
        Ok(None) | Err(_) => None,
    }
}

struct AckSlotValidation<'a> {
    physical: Vec<(usize, usize, &'a ItemStack)>,
    superseded: Vec<bool>,
    needs_shared_sync: bool,
}

fn inspect_acknowledged_slots<'a>(
    handler: &dyn ScreenHandler,
    slots: &'a [AcknowledgedSlots],
    physical_inventory: &Arc<dyn pumpkin_inventory::inventory::Inventory>,
) -> AckSlotValidation<'a> {
    let vehicle_slots = handler.get_behaviour().vehicle_slot_count();
    let mut needs_shared_sync = false;
    let mut superseded = vec![false; slots.len()];
    let mut physical = Vec::new();
    for (request_index, request) in slots.iter().enumerate() {
        for (slot, expected) in request {
            let name = slot.container_name.container_name;
            if name == ContainerName::Cursor {
                let actual = get_slot_stack(handler, slot, None);
                superseded[request_index] |=
                    actual.uid != expected.uid || !actual.are_equal(expected);
            } else if let Some(index) = map_bedrock_container_slot(handler, name, slot.slot_id) {
                if index < vehicle_slots {
                    // Other viewers can write the same cargo through another menu.
                    needs_shared_sync = true;
                } else if let Some(mapped) = handler.get_behaviour().slots.get(index)
                    && Arc::ptr_eq(&mapped.get_inventory(), physical_inventory)
                {
                    physical.push((request_index, mapped.get_index(), expected));
                }
            }
        }
    }
    AckSlotValidation {
        physical,
        superseded,
        needs_shared_sync,
    }
}

fn resync_stack_request_screens(player: &Player) {
    let personal: pumpkin_inventory::screen_handler::SharedScreenHandler =
        player.player_screen_handler.clone();
    if !player.is_active_screen(&personal) {
        player.resync_player_inventory_screen();
    }
    player.resync_active_inventory_screen();
}

pub(super) type AcknowledgedSlots = Vec<(ItemStackRequestSlotInfo, ItemStack)>;

fn final_acknowledged_slots(
    screen: &dyn ScreenHandler,
    mut requests: Vec<AcknowledgedSlots>,
    responses: &mut [ItemStackResponseInfo],
) -> Vec<AcknowledgedSlots> {
    let mut final_stacks = std::collections::HashMap::new();
    // Several wire slot names can refer to the same physical slot. Validate
    // every acknowledgement against the final committed or reported stack.
    for (request, response) in requests.iter_mut().zip(responses).rev() {
        let failed = response.result != 0;
        for (slot, expected) in request.iter_mut().rev() {
            let name = slot.container_name.container_name;
            let index = map_bedrock_container_slot(screen, name, slot.slot_id);
            if index.is_some() || name == ContainerName::Cursor {
                let (final_stack, from_failed_request) = final_stacks
                    .entry(index)
                    .or_insert_with(|| (expected.clone(), failed));
                if *from_failed_request && !failed {
                    response.containers.clear();
                }
                *expected = final_stack.clone();
            }
        }
        if response.containers.is_empty() {
            // A status-only acknowledgement has no slots to validate. Its writes
            // still contribute to the final expectations for earlier requests.
            request.clear();
        }
    }
    requests
}

/// Whether an equipment or beacon payment slot is unavailable on the open screen.
/// Such requests are rejected whole, before any stack changes.
fn touches_unroutable_slot(
    screen_handler: &dyn ScreenHandler,
    action: &pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
) -> bool {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;
    let slots = match action {
        A::Take {
            source,
            destination,
            ..
        }
        | A::Place {
            source,
            destination,
            ..
        } => [Some(source), Some(destination)],
        A::Swap { slot1, slot2 } => [Some(slot1), Some(slot2)],
        A::Drop { source, .. } | A::Destroy { source, .. } | A::Consume { source, .. } => {
            [Some(source), None]
        }
        _ => [None, None],
    };
    slots.into_iter().flatten().any(|slot| {
        let name = slot.container_name.container_name;
        matches!(
            name,
            ContainerName::Armor | ContainerName::Offhand | ContainerName::BeaconPayment
        ) && map_bedrock_container_slot(screen_handler, name, slot.slot_id).is_none()
    })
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
    let container_slots = screen_handler
        .get_behaviour()
        .slots
        .len()
        .saturating_sub(PlayerInventory::MAIN_SIZE);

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
            if is_player_screen {
                Some(36 + slot_id as usize)
            } else {
                Some(container_slots + 27 + slot_id as usize)
            }
        }
        ContainerName::Inventory | ContainerName::CombinedHotBarAndInventory => {
            if slot_id < 9 {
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
            }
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
    expected: ItemStack,
    write_order: usize,
    committed: Option<(usize, ItemStack)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotRecord {
    Write,
    Read,
}

pub(crate) fn record_update(
    updates: &mut Vec<SlotUpdate>,
    container_name: FullContainerName,
    slot_id: u8,
    stack: &ItemStack,
) {
    record_slot_update(updates, container_name, slot_id, stack, SlotRecord::Write);
}

fn record_physical_read(
    updates: &mut Vec<SlotUpdate>,
    container_name: FullContainerName,
    slot_id: u8,
    stack: &ItemStack,
) {
    record_slot_update(updates, container_name, slot_id, stack, SlotRecord::Read);
}

fn record_slot_update(
    updates: &mut Vec<SlotUpdate>,
    container_name: FullContainerName,
    slot_id: u8,
    stack: &ItemStack,
    record: SlotRecord,
) {
    let write_order = updates
        .iter()
        .map(|update| update.write_order)
        .max()
        .map_or(0, |order| order + 1);
    let committed = (record == SlotRecord::Write).then(|| (write_order, stack.clone()));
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
        existing.expected = stack.clone();
        existing.write_order = write_order;
        if committed.is_some() {
            existing.committed = committed;
        }
    } else {
        updates.push(SlotUpdate {
            container_name,
            slot_id,
            count,
            stack_id,
            expected: stack.clone(),
            write_order,
            committed,
        });
    }
}

/// Only the cursor has no physical slot. Reject aliases for other container types.
fn vehicle_action_slot(
    screen: &dyn ScreenHandler,
    info: &ItemStackRequestSlotInfo,
) -> Result<Option<usize>, ()> {
    let name = info.container_name.container_name;
    if name == ContainerName::Cursor {
        return (info.slot_id == 0).then_some(None).ok_or(());
    }
    let index = map_bedrock_container_slot(screen, name, info.slot_id).ok_or(())?;
    let vehicle = index < screen.get_behaviour().vehicle_slot_count();
    let valid = match name {
        ContainerName::HorseEquip => {
            vehicle && info.slot_id == 0 && screen.as_any().is::<MountScreenHandler>()
        }
        ContainerName::LevelEntity => vehicle,
        ContainerName::Inventory
        | ContainerName::HotBar
        | ContainerName::CombinedHotBarAndInventory => !vehicle,
        _ => false,
    };
    (valid && index < screen.get_behaviour().slots.len())
        .then_some(Some(index))
        .ok_or(())
}

/// A vehicle action must either commit both physical slots or leave both unchanged.
/// Player-only actions still use the ordinary inventory path.
fn handle_vehicle_action(
    screen: &mut dyn ScreenHandler,
    player: &Player,
    action: &pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
    updates: &mut Vec<SlotUpdate>,
) -> Option<bool> {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as Action;

    let (source, destination, count) = match action {
        Action::Take {
            count,
            source,
            destination,
        }
        | Action::Place {
            count,
            source,
            destination,
        } => (source, Some(destination), Some(*count)),
        Action::Swap { slot1, slot2 } => (slot1, Some(slot2), None),
        Action::Drop { source, count, .. }
        | Action::Destroy { source, count }
        | Action::Consume { source, count } => (source, None, Some(*count)),
        _ => return None,
    };
    // Route virtual results and player-only actions normally. Unknown names
    // can alias a physical slot in the legacy mapper and still need validation.
    let touches_vehicle = |info: &ItemStackRequestSlotInfo| {
        let name = info.container_name.container_name;
        matches!(name, ContainerName::HorseEquip | ContainerName::LevelEntity)
            || map_bedrock_container_slot(screen, name, info.slot_id)
                .is_some_and(|index| index < screen.get_behaviour().vehicle_slot_count())
    };
    if !touches_vehicle(source) && !destination.is_some_and(touches_vehicle) {
        return None;
    }
    let Ok(from) = vehicle_action_slot(screen, source) else {
        return Some(false);
    };
    let vehicle_slot = |index: Option<usize>| {
        index.is_some_and(|i| i < screen.get_behaviour().vehicle_slot_count())
    };
    if let Some(destination) = destination {
        let Ok(to) = vehicle_action_slot(screen, destination) else {
            return Some(false);
        };
        if !vehicle_slot(from) && !vehicle_slot(to) {
            return None;
        }
        if from == to {
            return Some(false);
        }
        return Some(exchange_vehicle_stacks(
            screen,
            player,
            [(source, from), (destination, to)],
            count,
            updates,
        ));
    }

    let index = from.filter(|&index| index < screen.get_behaviour().vehicle_slot_count())?;
    let slot = screen.get_behaviour().slots[index].clone();
    let before = slot.get_cloned_stack();
    let count = count?;
    if before.is_empty()
        || count == 0
        || count > before.item_count
        || !screen.get_behaviour().can_grab_from_slot(index)
        || !slot.can_take_items(player)
        || (source.stack_id > 0 && source.stack_id != before.uid.get())
        || !screen.can_use(player)
        || player.is_spectator()
    {
        return Some(false);
    }
    let mut after = before.clone();
    let removed = after.split(count);
    if after.is_empty() {
        after.clear();
    }
    if !slot
        .get_inventory()
        .update_stack(slot.get_index(), &mut |current| {
            if current.uid != before.uid || !current.are_equal(&before) {
                return false;
            }
            *current = after.clone();
            true
        })
    {
        return Some(false);
    }
    slot.mark_dirty();
    record_update(
        updates,
        source.container_name.clone(),
        source.slot_id,
        &after,
    );
    screen.set_received_stack(index, after);
    if matches!(action, Action::Drop { .. }) {
        screen.get_behaviour_mut().drop_item(player, removed, true);
    }
    Some(true)
}

fn exchange_vehicle_stacks(
    screen: &mut dyn ScreenHandler,
    player: &Player,
    slots: [(&ItemStackRequestSlotInfo, Option<usize>); 2],
    count: Option<u8>,
    updates: &mut Vec<SlotUpdate>,
) -> bool {
    let before = slots.map(|(info, _)| get_slot_stack(screen, info, None));
    let behaviour = screen.get_behaviour();
    let may_take = |i: usize| {
        slots[i].1.is_none_or(|index| {
            behaviour.can_grab_from_slot(index) && behaviour.slots[index].can_take_items(player)
        })
    };
    for (i, (info, _)) in slots.iter().enumerate() {
        if info.stack_id > 0 && (before[i].is_empty() || before[i].uid.get() != info.stack_id) {
            return false;
        }
    }
    let after = if let Some(count) = count {
        if count == 0 || before[0].is_empty() || count > before[0].item_count || !may_take(0) {
            return false;
        }
        let mut source = before[0].clone();
        let moved = source.split(count);
        if source.is_empty() {
            source.clear();
        }
        let destination = if before[1].is_empty() {
            moved
        } else {
            if !before[1].are_items_and_components_equal(&moved) {
                return false;
            }
            let Some(total) = before[1].item_count.checked_add(count) else {
                return false;
            };
            let mut merged = before[1].clone();
            merged.item_count = total;
            merged
        };
        [source, destination]
    } else {
        if (!before[0].is_empty() && !may_take(0)) || (!before[1].is_empty() && !may_take(1)) {
            return false;
        }
        [before[1].clone(), before[0].clone()]
    };
    for (i, stack) in after.iter().enumerate() {
        if stack.is_empty() || (count.is_some() && i == 0) {
            continue;
        }
        if let Some(index) = slots[i].1 {
            let slot = &behaviour.slots[index];
            if !behaviour.can_put_in_slot(index)
                || !slot.can_insert(stack)
                || stack.item_count > slot.get_max_item_count_for_stack(stack)
            {
                return false;
            }
        } else if stack.item_count > stack.get_max_stack_size() {
            return false;
        }
    }
    let vehicle = usize::from(
        slots[0]
            .1
            .is_none_or(|index| index >= behaviour.vehicle_slot_count()),
    );
    let other = 1 - vehicle;
    let Some(index) = slots[vehicle].1 else {
        return false;
    };
    if player.is_spectator()
        || !screen.can_use(player)
        || !behaviour.commit_vehicle_exchange(
            player.inventory(),
            index,
            &before[vehicle],
            &after[vehicle],
            slots[other].1,
            &before[other],
            &after[other],
        )
    {
        return false;
    }
    for ((info, index), stack) in slots.into_iter().zip(after) {
        record_update(updates, info.container_name.clone(), info.slot_id, &stack);
        if let Some(index) = index {
            screen.set_received_stack(index, stack);
        } else {
            screen.get_behaviour().invalidate_sync();
        }
    }
    true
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
        screen_handler.get_behaviour().invalidate_sync();
        return;
    }
    if let Some(screen_slot) = map_bedrock_container_slot(
        screen_handler,
        slot_info.container_name.container_name,
        slot_info.slot_id,
    ) {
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
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            let slot2 = screen_handler.get_behaviour().slots[2].get_cloned_stack();
            for slot_id in [0, 1, 2] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::SmithingTableTemplate,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::SmithingTableInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::SmithingTableMaterial,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot2,
                );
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
                record_preview_update(
                    updates,
                    ContainerName::SmithingTableResultPreview,
                    3,
                    &result_stack,
                );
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
    async fn closed_boat_menu_keeps_committed_status_without_stale_slots()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, EntityBase, vehicle::boat::BoatEntity};
        use crate::world::vehicle_tests::{CENTER, bedrock_rider, vehicle_world};
        use pumpkin_data::entity::EntityType;
        use pumpkin_protocol::Packet;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (player, mut packets) = bedrock_rider(&server, &world, "BoatAck").await?;
        let client = player.client.bedrock().ok_or("missing client")?;
        player
            .screen_handler_sync_handler
            .store_player(player.clone());
        player.get_entity().set_sneaking(true);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_CHEST_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(boat.interact(&player, &mut ItemStack::EMPTY.clone()));
        let owner = player.screen_owner();
        let response = CItemStackResponse {
            responses: vec![
                ItemStackResponseInfo {
                    result: 0,
                    client_request_id: VarInt(-1),
                    containers: vec![ItemStackResponseContainerInfo {
                        full_container_name: FullContainerName {
                            container_name: ContainerName::LevelEntity,
                            dynamic_id: None,
                        },
                        slots: Vec::new(),
                    }],
                },
                ItemStackResponseInfo {
                    result: 1,
                    client_request_id: VarInt(-2),
                    containers: Vec::new(),
                },
            ],
        };
        player.close_handled_screen();
        assert!(matches!(
            client.enqueue_stack_request_response(
                &player,
                &owner.handler,
                &[Vec::new(), Vec::new()],
                &response,
                Some(&owner)
            ),
            StackResponseDelivery::ResyncNow
        ));
        let payload = std::iter::from_fn(|| packets.try_recv().ok())
            .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
            .find_map(|(id, payload)| {
                (i32::from(id) == CItemStackResponse::PACKET_ID).then_some(payload)
            })
            .ok_or("missing acknowledgement")?;
        // Success with a present, empty list, then failure without a list.
        assert_eq!(payload.as_ref(), &[2, 0, 1, 1, 0, 1, 3, 0]);
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn malformed_stack_response_extra_is_not_forwarded() {
        let truncated = bytes::Bytes::from_static(&[0x94, 0x01, 1, 0]);
        assert!(
            filter_stale_stack_response_extra(truncated, 2225, &rustc_hash::FxHashSet::default())
                .is_none()
        );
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
    fn physical_read_does_not_replace_the_committed_write() {
        let container = FullContainerName {
            container_name: ContainerName::HotBar,
            dynamic_id: None,
        };
        let first = ItemStack::new(1, &Item::STICK);
        let later = ItemStack::new(2, &Item::STICK);
        let mut updates = Vec::new();
        record_physical_read(&mut updates, container.clone(), 0, &first);
        assert!(updates[0].committed.is_none());

        record_update(&mut updates, container.clone(), 0, &first);
        record_physical_read(&mut updates, container, 0, &later);
        assert_eq!(updates[0].expected.uid, later.uid);
        assert_eq!(
            updates[0]
                .committed
                .as_ref()
                .map(|(order, stack)| (*order, stack.uid)),
            Some((1, first.uid))
        );
    }

    #[test]
    fn acknowledgements_keep_the_last_write_across_slot_aliases() {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));
        let mut handler = MountScreenHandler::new(
            1,
            &inventory,
            Arc::new(SimpleInventory::new(0)),
            Arc::new(SimpleInventory::new(1)),
            Arc::new(SimpleInventory::new(1)),
            0,
        );
        handler.bedrock_equip_slot = Some(MountScreenHandler::SLOT_SADDLE);
        let first = ItemStack::new(2, &Item::STICK);
        let last = ItemStack::new(3, &Item::STICK);
        let replacement = ItemStack::new(3, &Item::STICK);
        let ack = |container_name, stack: &ItemStack| {
            let container = FullContainerName {
                container_name,
                dynamic_id: None,
            };
            let mut updates = Vec::new();
            record_update(&mut updates, container.clone(), 0, stack);
            let update = updates.remove(0);
            vec![(
                ItemStackRequestSlotInfo {
                    container_name: container,
                    slot_id: update.slot_id,
                    stack_id: update.stack_id.0,
                },
                update.expected,
            )]
        };
        let requests = vec![
            ack(ContainerName::HotBar, &first),
            ack(ContainerName::Inventory, &last),
        ];
        inventory.set_slot(0, replacement.clone());

        let mut responses = std::array::from_fn::<_, 2, _>(|id| ItemStackResponseInfo {
            result: 0,
            client_request_id: (id as i32).into(),
            containers: vec![ItemStackResponseContainerInfo {
                full_container_name: requests[id][0].0.container_name.clone(),
                slots: Vec::new(),
            }],
        });
        let requests = final_acknowledged_slots(&handler, requests, &mut responses);
        assert_eq!(requests[0][0].0.stack_id, first.uid.get());
        assert_eq!(requests[1][0].0.stack_id, last.uid.get());
        for request in requests {
            let (slot, expected) = &request[0];
            assert_eq!(expected.uid, last.uid);
            assert_eq!(get_slot_stack(&handler, slot, None).uid, replacement.uid);
        }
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
