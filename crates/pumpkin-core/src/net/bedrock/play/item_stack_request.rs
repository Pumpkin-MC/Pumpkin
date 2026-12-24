#[allow(clippy::wildcard_imports)]
use super::*;
use crate::entity::player::{bedrock_container_slot, is_bedrock_ui_screen};
use pumpkin_data::screen::WindowType;
use pumpkin_inventory::mount_screen_handler::MountScreenHandler;
use pumpkin_inventory::{
    anvil::anvil_screen_handler::AnvilScreenHandler, beacon_screen_handler::BeaconScreenHandler,
    cartography_table_screen_handler::CartographyTableScreenHandler,
    grindstone_screen_handler::GrindstoneScreenHandler, loom_screen_handler::LoomScreenHandler,
    smithing_table_screen_handler::SmithingTableScreenHandler,
    stonecutter_screen_handler::StonecutterScreenHandler,
};
use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo;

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
    #[allow(clippy::too_many_lines)]
    pub fn handle_item_stack_request(
        &self,
        player: &Arc<Player>,
        packet: pumpkin_protocol::bedrock::server::item_stack_request::SItemStackRequest,
    ) {
        use pumpkin_protocol::bedrock::client::item_stack_response::{
            CItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponseInfo,
            ItemStackResponseSlotInfo,
        };
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction;

        let (responses, inventory_updated) = {
            let current_screen_handler = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut screen_handler = current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let mut responses = Vec::with_capacity(packet.requests.len());
            let log_requests = tracing::enabled!(tracing::Level::DEBUG);

            for mut request in packet.requests {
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
                    if log_requests {
                        tracing::debug!("Item stack request {}: {action:?}", request.request_id.0);
                    }
                    let is_consume = matches!(action, ItemStackRequestAction::Consume { .. });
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

                                    update_slot_stack(
                                        player,
                                        handler,
                                        &destination,
                                        dest_stack.clone(),
                                    );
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
                                    record_container_inputs(&*screen_handler, &mut updates);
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
                                    player,
                                    &mut *screen_handler,
                                    &source,
                                    source_stack.clone(),
                                );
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
                                record_container_inputs(&*screen_handler, &mut updates);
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

                                update_slot_stack(
                                    player,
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
                            if is_consume
                                && is_consumed_by_result(source.container_name.container_name)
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
                                    player,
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
                        // TODO: The recipe book takes its ingredients from the inventory, but this
                        // reads the crafting grid.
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

                                created_item = craft_screen_result(
                                    player,
                                    &*screen_handler,
                                    repetitions.max(1),
                                    &mut updates,
                                );
                                if created_item.is_none() {
                                    result = 1;
                                    break;
                                }
                                crafting_inputs_consumed = true;
                                continue;
                            }

                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Smithing)
                            {
                                if let Some(handler) = screen_handler
                                    .as_any()
                                    .downcast_ref::<SmithingTableScreenHandler>()
                                {
                                    handler.update_output();
                                }
                                // The result is not refreshed between crafts, so craft only once.
                                created_item =
                                    craft_screen_result(player, &*screen_handler, 1, &mut updates);
                                if created_item.is_none() {
                                    result = 1;
                                    break;
                                }
                                crafting_inputs_consumed = true;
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
                                    // TODO: Send PlayerEnchantOptions, without it the client shows no
                                    // choice. It then puts the item back through the created output,
                                    // so the input and lapis must not be consumed a second time.
                                    record_container_inputs(&*screen_handler, &mut updates);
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
                                record_container_inputs(&*screen_handler, &mut updates);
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

                if result != 0 {
                    tracing::debug!(
                        "Rejected item stack request {} on {:?}",
                        request.request_id.0,
                        screen_handler.window_type()
                    );
                }

                if result == 0 {
                    refresh_specialized_screen_results(
                        player.as_ref(),
                        &mut *screen_handler,
                        &request.filter_strings,
                    );
                }

                let mut container_infos = Vec::new();
                if result == 0 {
                    for update in updates {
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

                responses.push(ItemStackResponseInfo {
                    result,
                    client_request_id: request.request_id,
                    containers: container_infos,
                });
            }

            // Send updates to Java client
            screen_handler.send_content_updates();

            // Collect inventory updates if we modified player inventory
            let mut inventory_updated = false;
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

            (responses, inventory_updated)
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
    }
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
        ContainerName::BeaconPayment => (matches!(slot_id, 0 | 27)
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

/// Reports the current input stacks of a UI screen. The client fills the result slot itself.
fn record_container_inputs(screen_handler: &dyn ScreenHandler, updates: &mut Vec<SlotUpdate>) {
    let window_type = screen_handler.window_type();
    if !is_bedrock_ui_screen(window_type) {
        return;
    }
    let result_slot = map_bedrock_container_slot(screen_handler, ContainerName::CreatedOutput, 0);
    for (index, slot) in screen_handler.get_behaviour().slots.iter().enumerate() {
        if Some(index) == result_slot {
            continue;
        }
        let Some((container_name, slot_id)) = bedrock_container_slot(window_type, index) else {
            break;
        };
        record_update(
            updates,
            FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            &slot.get_cloned_stack(),
        );
    }
}

/// Whether taking the result already uses up this slot, so a `Consume` must not do it again.
const fn is_consumed_by_result(container_name: ContainerName) -> bool {
    matches!(
        container_name,
        ContainerName::CraftingInput
            | ContainerName::StonecutterInput
            | ContainerName::SmithingTableTemplate
            | ContainerName::SmithingTableInput
            | ContainerName::SmithingTableMaterial
            | ContainerName::AnvilInput
            | ContainerName::AnvilMaterial
            | ContainerName::GrindstoneInput
            | ContainerName::GrindstoneAdditional
            | ContainerName::LoomInput
            | ContainerName::LoomDye
            | ContainerName::LoomMaterial
            | ContainerName::CartographyInput
            | ContainerName::CartographyAdditional
    )
}

/// Crafts the result of a stonecutter or smithing table and uses up its inputs.
fn craft_screen_result(
    player: &Player,
    screen_handler: &dyn ScreenHandler,
    repetitions: u8,
    updates: &mut Vec<SlotUpdate>,
) -> Option<ItemStack> {
    let result_slot = map_bedrock_container_slot(screen_handler, ContainerName::CreatedOutput, 0)?;
    let output_slot = screen_handler.get_behaviour().slots[result_slot].clone();
    let mut output = output_slot.get_cloned_stack();
    if output.is_empty() || !output_slot.can_take_items(player) {
        return None;
    }
    let crafted = take_crafted_output(player, &output_slot, &output, repetitions);
    if crafted == 0 {
        return None;
    }
    output.item_count = output.item_count.saturating_mul(crafted);
    record_container_inputs(screen_handler, updates);
    Some(output)
}

#[allow(clippy::too_many_lines)]
fn refresh_specialized_screen_results(
    player: &Player,
    screen_handler: &mut dyn ScreenHandler,
    filter_strings: &[String],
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
            }
        }
        WindowType::Grindstone => {
            if let Some(grindstone) = screen_handler
                .as_any_mut()
                .downcast_mut::<GrindstoneScreenHandler>()
            {
                grindstone.create_result();
            }
        }
        WindowType::Stonecutter => {
            if let Some(stonecutter) = screen_handler
                .as_any_mut()
                .downcast_mut::<StonecutterScreenHandler>()
            {
                stonecutter.update_output();
            }
        }
        WindowType::Loom => {
            if let Some(loom) = screen_handler
                .as_any_mut()
                .downcast_mut::<LoomScreenHandler>()
            {
                loom.slots_changed();
            }
        }
        WindowType::Smithing => {
            if let Some(smithing) = screen_handler
                .as_any_mut()
                .downcast_mut::<SmithingTableScreenHandler>()
            {
                smithing.update_output();
            }
        }
        WindowType::CartographyTable => {
            if let Some(cartography) = screen_handler
                .as_any_mut()
                .downcast_mut::<CartographyTableScreenHandler>()
            {
                cartography.slots_changed();
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        data::VanillaData,
        net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client},
        test_support::TestServer,
    };
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_data::{
        bedrock_recipe::STONECUTTER_RECIPES,
        dimension::Dimension,
        item::{Item, JavaToBedrockItemMapping},
        recipes::{RECIPES_STONECUTTING, RecipeIngredientTypes},
    };
    use pumpkin_inventory::{
        SimpleInventory, build_equipment_slots,
        crafting::crafting_screen_handler::CraftingTableScreenHandler,
        entity_equipment::EntityEquipment,
    };
    use pumpkin_protocol::bedrock::server::item_stack_request::{
        ItemStackRequest, ItemStackRequestAction, SItemStackRequest,
    };
    use std::sync::Mutex;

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

    fn slot(container_name: ContainerName, slot_id: u8) -> ItemStackRequestSlotInfo {
        ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack_id: 0,
        }
    }

    /// Opens a screen with the given inputs and sends the actions of a real craft.
    /// Returns the inputs left and the stack in the first hotbar slot.
    fn craft_on_screen(
        client: &BedrockClient,
        player: &Arc<Player>,
        handler: &Arc<Mutex<dyn ScreenHandler>>,
        inputs: &[(ItemStack, ContainerName, u8)],
        recipe_id: u32,
        repetitions: u8,
    ) -> (Vec<u8>, ItemStack) {
        for (index, (stack, _, _)) in inputs.iter().enumerate() {
            handler.lock().unwrap().get_behaviour().slots[index].set_stack(stack.clone());
        }
        *player.current_screen_handler.lock().unwrap() = handler.clone();

        let mut actions = vec![ItemStackRequestAction::CraftRecipe {
            recipe_id: VarUInt(recipe_id),
            repetitions,
        }];
        actions.extend(
            inputs
                .iter()
                .map(|(_, name, id)| ItemStackRequestAction::Consume {
                    count: repetitions,
                    source: slot(*name, *id),
                }),
        );
        actions.push(ItemStackRequestAction::Place {
            count: 64,
            source: slot(ContainerName::CreatedOutput, 50),
            destination: slot(ContainerName::HotBar, 0),
        });
        client.handle_item_stack_request(
            player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: VarInt(-1),
                    actions,
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );

        let left = (0..inputs.len())
            .map(|index| {
                handler.lock().unwrap().get_behaviour().slots[index]
                    .get_cloned_stack()
                    .item_count
            })
            .collect();
        (left, player.inventory().get_slot(0))
    }

    fn cut_every_recipe(
        server: &Server,
        client: &BedrockClient,
        player: &Arc<Player>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for recipe in RECIPES_STONECUTTING {
            let RecipeIngredientTypes::Simple(input) = recipe.ingredient else {
                return Err("a stonecutter recipe with several inputs".into());
            };
            let item = |name: &str| Item::from_registry_key(name.trim_start_matches("minecraft:"));
            let input = item(input).ok_or("unknown input")?;
            let output = item(recipe.result.id).ok_or("unknown output")?;
            let bedrock = JavaToBedrockItemMapping::from_java_item_id(output.id)
                .ok_or("no bedrock output")?;
            let network_id = STONECUTTER_RECIPES
                .iter()
                .find(|recipe| {
                    recipe.output_item_id == bedrock.bedrock_item.id
                        && recipe.output_aux_value == bedrock.bedrock_data
                })
                .ok_or_else(|| format!("bedrock cannot cut {}", recipe.result.id))?
                .network_id;
            for (count, repetitions) in [(1, 1), (5, 3)] {
                player.inventory().set_slot(0, ItemStack::EMPTY.clone());
                let (left, result) = craft_on_screen(
                    client,
                    player,
                    &(Arc::new(Mutex::new(StonecutterScreenHandler::new(
                        2,
                        player.inventory(),
                        Some(server.recipe_manager.clone()),
                    ))) as Arc<Mutex<dyn ScreenHandler>>),
                    &[(
                        ItemStack::new(count, input),
                        ContainerName::StonecutterInput,
                        3,
                    )],
                    network_id,
                    repetitions,
                );
                assert_eq!(left, [count - repetitions], "{}", recipe.result.id);
                assert_eq!(result.item, output);
                assert_eq!(result.item_count, repetitions * recipe.result.count);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn smithing_and_stonecutter_requests_use_each_input_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let basic = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let server = TestServer::configured(
            folder,
            Server::new(
                basic,
                advanced,
                TelemetryConfig::default(),
                VanillaData::default(),
                vec![],
            ),
        )?;
        let world = server
            .get_loaded_world(&Dimension::OVERWORLD)
            .ok_or("missing world")?;
        let client = test_client(&server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: uuid::Uuid::from_u128(1),
                name: "Crafter".into(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));

        let (left, result) = craft_on_screen(
            &client,
            &player,
            &(Arc::new(Mutex::new(SmithingTableScreenHandler::new(
                1,
                player.inventory(),
                None,
            ))) as Arc<Mutex<dyn ScreenHandler>>),
            &[
                (
                    ItemStack::new(2, &Item::NETHERITE_UPGRADE_SMITHING_TEMPLATE),
                    ContainerName::SmithingTableTemplate,
                    53,
                ),
                (
                    ItemStack::new(1, &Item::DIAMOND_SWORD),
                    ContainerName::SmithingTableInput,
                    51,
                ),
                (
                    ItemStack::new(3, &Item::NETHERITE_INGOT),
                    ContainerName::SmithingTableMaterial,
                    52,
                ),
            ],
            // The template and inputs decide the result, not the recipe id.
            1,
            1,
        );
        assert_eq!(left, [1, 0, 2]);
        assert_eq!(result.item, &Item::NETHERITE_SWORD);
        assert_eq!(result.item_count, 1);

        cut_every_recipe(&server, &client, &player)?;
        client.session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn specialized_containers_map_output_slots_correctly() {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));

        // Stonecutter
        let stonecutter = StonecutterScreenHandler::new(1, &inventory, None);
        assert_eq!(
            get_output_screen_slot(
                &stonecutter,
                &slot(ContainerName::StonecutterResultPreview, 0)
            ),
            Some(1)
        );
        assert_eq!(
            get_output_screen_slot(&stonecutter, &slot(ContainerName::CreatedOutput, 0)),
            Some(1)
        );
        assert_eq!(
            get_output_screen_slot(&stonecutter, &slot(ContainerName::StonecutterInput, 0)),
            None
        );

        // Anvil
        let anvil_inv = Arc::new(SimpleInventory::new(3));
        let anvil = AnvilScreenHandler::new(1, &inventory, anvil_inv);
        assert_eq!(
            get_output_screen_slot(&anvil, &slot(ContainerName::AnvilResultPreview, 0)),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&anvil, &slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&anvil, &slot(ContainerName::AnvilInput, 0)),
            None
        );

        // Grindstone
        let grindstone_inv = Arc::new(SimpleInventory::new(3));
        let grindstone = GrindstoneScreenHandler::new(1, &inventory, grindstone_inv);
        assert_eq!(
            get_output_screen_slot(
                &grindstone,
                &slot(ContainerName::GrindstoneResultPreview, 0)
            ),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&grindstone, &slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );

        // Loom
        let loom = LoomScreenHandler::new(1, &inventory);
        assert_eq!(
            get_output_screen_slot(&loom, &slot(ContainerName::LoomResultPreview, 0)),
            Some(3)
        );
        assert_eq!(
            get_output_screen_slot(&loom, &slot(ContainerName::CreatedOutput, 0)),
            Some(3)
        );

        // Smithing Table
        let smithing = SmithingTableScreenHandler::new(1, &inventory, None);
        assert_eq!(
            get_output_screen_slot(
                &smithing,
                &slot(ContainerName::SmithingTableResultPreview, 0)
            ),
            Some(3)
        );
        assert_eq!(
            get_output_screen_slot(&smithing, &slot(ContainerName::CreatedOutput, 0)),
            Some(3)
        );

        // Cartography Table
        let cartography = CartographyTableScreenHandler::new(1, &inventory);
        assert_eq!(
            get_output_screen_slot(
                &cartography,
                &slot(ContainerName::CartographyResultPreview, 0)
            ),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&cartography, &slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );
    }
}
