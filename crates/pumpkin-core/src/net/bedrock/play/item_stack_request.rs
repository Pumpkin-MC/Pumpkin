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

        let inventory_updated = {
            let mut inventory_updated = false;
            let mut refresh_cursor = false;
            let mut refresh_screen = false;
            let mut refresh_grid = false;
            let current_screen_handler = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut screen_handler = current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let mut responses = Vec::with_capacity(packet.requests.len());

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
                    if player.detached_container(&*screen_handler) {
                        result = 1;
                        break;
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

                                let Ok(furnace) = prepare_output_take(
                                    player,
                                    &*screen_handler,
                                    &source,
                                    &source_stack,
                                    crafting_inputs_consumed,
                                    &mut updates,
                                ) else {
                                    result = 1;
                                    break;
                                };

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

                                if let Some(slot) = furnace {
                                    slot.on_take_item(
                                        player.as_ref(),
                                        &dest_stack.copy_with_count(count),
                                    );
                                }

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
                            let Ok(furnace) = prepare_output_take(
                                player,
                                &*screen_handler,
                                &source,
                                &source_stack,
                                crafting_inputs_consumed,
                                &mut updates,
                            ) else {
                                result = 1;
                                break;
                            };
                            let count = count.min(source_stack.item_count);
                            if count > 0 {
                                let dropped_stack = source_stack.copy_with_count(count);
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

                                if let Some(slot) = furnace {
                                    slot.on_take_item(player.as_ref(), &dropped_stack);
                                }
                                // Drop callbacks can break the box and collect its remaining contents.
                                player.throw_item(dropped_stack);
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

                // Error responses carry no slots. Earlier actions can still have committed
                // before a later action found a detached box or an invalid source.
                // Trading and crafting can move payments or remainders into the
                // inventory even when only the screen slots appear in updates.
                inventory_updated |= result != 0 && !updates.is_empty();
                for update in &updates {
                    match update.container_name.container_name {
                        ContainerName::Inventory
                        | ContainerName::CombinedHotBarAndInventory
                        | ContainerName::HotBar => inventory_updated = true,
                        ContainerName::Cursor => refresh_cursor |= result != 0,
                        ContainerName::CraftingInput if screen_handler.window_type().is_none() => {
                            refresh_grid |= result != 0;
                        }
                        _ => refresh_screen |= result != 0,
                    }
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

            screen_handler.send_content_updates();
            drop(screen_handler);
            self.try_enqueue_client_packet(&CItemStackResponse { responses });

            // Packet observers can close this screen or open a replacement.
            let still_open = || {
                Arc::ptr_eq(
                    &current_screen_handler,
                    &player
                        .current_screen_handler
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                )
            };
            if (refresh_screen || refresh_grid || refresh_cursor) && still_open() {
                let screen = current_screen_handler
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let behaviour = screen.get_behaviour();
                let cursor = behaviour
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let contents =
                    (refresh_screen && !player.detached_container(&*screen)).then(|| {
                        use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
                        let slots = behaviour
                            .slots
                            .iter()
                            .map(|slot| ItemStackSerializer::from(slot.get_cloned_stack()))
                            .collect::<Vec<_>>();
                        (screen.sync_id(), screen.window_type(), slots)
                    });
                let grid = refresh_grid.then(|| {
                    behaviour
                        .slots
                        .iter()
                        .skip(1)
                        .take(4)
                        .map(|slot| slot.get_cloned_stack())
                        .collect::<Vec<_>>()
                });
                drop(screen);

                if let Some((id, kind, slots)) = contents
                    && still_open()
                {
                    use pumpkin_protocol::{
                        codec::item_stack_seralizer::ItemStackSerializer,
                        java::client::play::CSetContainerContent,
                    };
                    player.enqueue_inventory_packet(
                        &CSetContainerContent::new(
                            VarInt(id.into()),
                            VarInt(0),
                            &slots,
                            &ItemStackSerializer::from(cursor.clone()),
                        ),
                        kind,
                    );
                }
                if let Some(grid) = grid {
                    for (index, stack) in (28..32).zip(grid) {
                        if !still_open() {
                            break;
                        }
                        send_bedrock_inventory_slot(
                            self,
                            (59, ContainerName::CraftingInput, index),
                            &stack,
                        );
                    }
                }
                if refresh_cursor && still_open() {
                    self.send_cursor_content(NetworkItemStackDescriptor::from(&cursor));
                }
            }
            inventory_updated
        };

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

// Crafting previews consume their inputs before the output changes. Furnace XP
// listeners can break the furnace, so defer that callback until the items have moved.
fn prepare_output_take(
    player: &Player,
    screen: &dyn ScreenHandler,
    source: &ItemStackRequestSlotInfo,
    stack: &ItemStack,
    crafting_inputs_consumed: bool,
    updates: &mut Vec<SlotUpdate>,
) -> Result<Option<Arc<dyn pumpkin_inventory::slot::Slot>>, ()> {
    let Some(index) = get_output_screen_slot(screen, source) else {
        return Ok(None);
    };
    let furnace = matches!(
        screen.window_type(),
        Some(WindowType::Furnace | WindowType::BlastFurnace | WindowType::Smoker)
    );
    if crafting_inputs_consumed && !furnace {
        return Ok(None);
    }
    let slot = &screen.get_behaviour().slots[index];
    if !slot.can_take_items(player) {
        return Err(());
    }
    if furnace {
        return Ok(Some(slot.clone()));
    }
    slot.on_take_item(player, stack);
    record_specialized_container_input_updates(screen, updates);
    Ok(None)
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
        for (index, slot) in (28..32).zip(screen_handler.get_behaviour().slots.iter().skip(1)) {
            record_update(
                updates,
                FullContainerName {
                    container_name: ContainerName::CraftingInput,
                    dynamic_id: None,
                },
                index,
                &slot.get_cloned_stack(),
            );
        }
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

    async fn request_player(
        server: &Arc<crate::server::Server>,
    ) -> Result<(Arc<BedrockClient>, Arc<Player>), Box<dyn std::error::Error>> {
        use crate::net::{
            ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client,
        };
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let client = test_client(server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: uuid::Uuid::new_v4(),
                name: "PartialRequest".into(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            pumpkin_util::GameMode::Survival,
        ));
        assert!(server.admit_player(&world, &player));
        Ok((client, player))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_take_during_furnace_xp() -> Result<(), Box<dyn std::error::Error>> {
        check_furnace_output(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_drop_during_furnace_xp() -> Result<(), Box<dyn std::error::Error>> {
        check_furnace_output(true).await
    }

    struct BreakFurnace(pumpkin_util::math::position::BlockPos);

    impl crate::plugin::EventRwHandler<crate::plugin::player::exp_change::PlayerExpChangeEvent>
        for BreakFurnace
    {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<crate::server::Server>,
            event: &'a mut crate::plugin::player::exp_change::PlayerExpChangeEvent,
        ) -> crate::plugin::BoxFuture<'a, ()> {
            Box::pin(async move {
                event.player.world().set_block_state(
                    &self.0,
                    pumpkin_data::Block::AIR.default_state.id,
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            })
        }
    }

    fn furnace_action(
        drop_output: bool,
    ) -> pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction;
        let slot = |container_name| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id: 0,
            stack_id: 0,
        };
        let source = slot(ContainerName::FurnaceResult);
        if drop_output {
            ItemStackRequestAction::Drop {
                count: 1,
                source,
                randomly: false,
            }
        } else {
            ItemStackRequestAction::Take {
                count: 1,
                source,
                destination: slot(ContainerName::Inventory),
            }
        }
    }

    async fn check_furnace_output(drop_output: bool) -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{PropertyDelegate, furnace::FurnaceBlockEntity};
        use pumpkin_data::Block;
        use pumpkin_inventory::{
            Inventory, furnace_like::furnace_like_screen_handler::FurnaceLikeScreenHandler,
        };
        use pumpkin_protocol::bedrock::server::item_stack_request::{
            ItemStackRequest, SItemStackRequest,
        };
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let (client, player) = request_player(&server).await?;
        let world = player.world();
        let pos = pumpkin_util::math::position::BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::FURNACE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let furnace = Arc::new(FurnaceBlockEntity::new(pos));
        furnace
            .recipes_used
            .lock()
            .unwrap()
            .insert("minecraft:iron_ingot_from_smelting_iron_ore".into(), 10);
        furnace.set_stack(2, ItemStack::new(2, &Item::IRON_INGOT));
        world.add_block_entity(furnace.clone());
        let properties: Arc<dyn PropertyDelegate> = furnace.clone();
        let handler = FurnaceLikeScreenHandler::new(
            1,
            player.inventory(),
            furnace.clone(),
            &properties,
            furnace,
            WindowType::Furnace,
        );
        player.open_handled_screen_direct(
            Arc::new(Mutex::new(handler)),
            &pumpkin_util::text::TextComponent::text("Furnace"),
        );
        server.plugin_manager.register_blocking(
            Arc::new(BreakFurnace(pos)),
            crate::plugin::EventPriority::Normal,
            None,
        );
        client.handle_item_stack_request(
            &player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: VarInt(1),
                    actions: vec![furnace_action(drop_output)],
                    filter_strings: vec![],
                    filter_cause: 0,
                }],
            },
        );
        assert_eq!(world.get_block(&pos), &Block::AIR);
        // Ten iron smelts award seven points, exactly one level.
        assert_eq!(player.get_experience_level(), 1);
        assert_eq!(player.get_total_experience(), 0);
        let held = player.inventory.count(&Item::IRON_INGOT);
        assert_eq!(held, u8::from(!drop_output));
        let dropped: u32 = world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.get_item_entity())
            .map(|item| {
                let stack = item.get_item_stack().lock().unwrap();
                assert_eq!(stack.item, &Item::IRON_INGOT);
                u32::from(stack.item_count)
            })
            .sum();
        assert_eq!(dropped + u32::from(held), 2);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_failed_request_resends_committed_inventory_and_cursor()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::net::bedrock::nethernet::test_packets;
        use pumpkin_protocol::{
            bedrock::{
                client::item_stack_response::CItemStackResponse,
                server::item_stack_request::{
                    ItemStackRequest, ItemStackRequestAction, SItemStackRequest,
                },
            },
            packet::Packet,
            serial::PacketRead,
        };
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let (client, player) = request_player(&server).await?;
        let stack = ItemStack::new(3, &Item::DIAMOND);
        let uid = stack.uid;
        player.inventory().main_inventory.write().unwrap()[0] = stack;
        let slot = |container_name| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id: 0,
            stack_id: 0,
        };
        let swap = ItemStackRequestAction::Swap {
            slot1: slot(ContainerName::Inventory),
            slot2: slot(ContainerName::Cursor),
        };
        let reject = || ItemStackRequestAction::Drop {
            count: 1,
            source: slot(ContainerName::Inventory),
            randomly: false,
        };
        let request = |actions| SItemStackRequest {
            requests: vec![ItemStackRequest {
                request_id: VarInt(7),
                actions,
                filter_strings: vec![],
                filter_cause: 0,
            }],
        };
        test_packets(&client).await;
        client.handle_item_stack_request(&player, request(vec![swap, reject()]));
        assert!(player.inventory().main_inventory.read().unwrap()[0].is_empty());
        let mut response = false;
        let mut refreshed = Vec::new();
        for packet in test_packets(&client).await {
            let mut payload = packet.as_ref();
            let id = VarUInt::read(&mut payload)?.0 as i32;
            if id == CItemStackResponse::PACKET_ID {
                assert_eq!(VarUInt::read(&mut payload)?.0, 1);
                assert_eq!(u8::read(&mut payload)?, 1);
                assert_eq!(VarInt::read(&mut payload)?.0, 7);
                assert!(!bool::read(&mut payload)?);
                response = true;
            } else if response && id == CInventoryContent::PACKET_ID {
                let window = VarUInt::read(&mut payload)?.0;
                let slots = VarUInt::read(&mut payload)?.0;
                let first = NetworkItemStackDescriptor::read(&mut payload)?;
                if window == 59 {
                    assert_eq!(slots, 1);
                    assert_eq!(first.net_id, Some(uid));
                    assert_eq!(first.stack_size, 3);
                } else {
                    assert_eq!(slots, 36);
                    assert_eq!(first.stack_size, 0);
                }
                refreshed.push(window);
            }
        }
        assert!(response);
        assert_eq!(refreshed, [59, 0]);
        client.handle_item_stack_request(&player, request(vec![reject()]));
        assert!(!test_packets(&client).await.iter().any(|packet| {
            VarUInt::read(&mut packet.as_ref()).unwrap().0 as i32 == CInventoryContent::PACKET_ID
        }));
        server.shutdown().await;
        Ok(())
    }

    fn expected_transfer_packet(
        client: &BedrockClient,
        destination: &ItemStackRequestSlotInfo,
        item: NetworkItemStackDescriptor,
    ) -> Result<bytes::Bytes, Box<dyn std::error::Error>> {
        use pumpkin_protocol::bedrock::client::inventory_slot::CInventorySlot;
        Ok(
            if destination.container_name.container_name == ContainerName::LevelEntity {
                let mut slots = vec![NetworkItemStackDescriptor::default(); 27];
                slots[0] = item;
                client.serialize_packet(&CInventoryContent {
                    container_id: VarUInt(1),
                    slots,
                    full_container_name: FullContainerName {
                        container_name: ContainerName::LevelEntity,
                        dynamic_id: None,
                    },
                    storage_item: NetworkItemStackDescriptor::default(),
                })?
            } else {
                client.serialize_packet(&CInventorySlot {
                    container_id: VarUInt(if destination.slot_id == 28 { 59 } else { 1 }),
                    slot: VarUInt(u32::from(destination.slot_id)),
                    full_container_name: Some(FullContainerName {
                        container_name: ContainerName::CraftingInput,
                        dynamic_id: None,
                    }),
                    storage_item: None,
                    item,
                })?
            },
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_failed_transfer_refreshes_grid_and_open_chest()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::net::bedrock::nethernet::test_packets;
        use pumpkin_protocol::{
            bedrock::{
                client::item_stack_response::CItemStackResponse,
                server::item_stack_request::{
                    ItemStackRequest, ItemStackRequestAction, SItemStackRequest,
                },
            },
            packet::Packet,
            serial::PacketRead,
        };
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let (client, player) = request_player(&server).await?;
        player
            .screen_handler_sync_handler
            .store_player(player.clone());
        let slot = |container_name, slot_id| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack_id: 0,
        };
        for destination in [
            slot(ContainerName::CraftingInput, 32),
            slot(ContainerName::LevelEntity, 0),
            slot(ContainerName::CraftingInput, 28),
        ] {
            if destination.slot_id == 32 {
                let handler = CraftingTableScreenHandler::new(1, player.inventory(), None);
                player.open_handled_screen_direct(
                    Arc::new(Mutex::new(handler)),
                    &pumpkin_util::text::TextComponent::text("Craft"),
                );
            } else if destination.container_name.container_name == ContainerName::LevelEntity {
                let handler =
                    pumpkin_inventory::generic_container_screen_handler::create_generic_9x3(
                        1,
                        player.inventory(),
                        Arc::new(SimpleInventory::new(27)),
                        player.as_ref(),
                    );
                player.open_handled_screen_direct(
                    Arc::new(Mutex::new(handler)),
                    &pumpkin_util::text::TextComponent::text("Chest"),
                );
            } else {
                player.on_handled_screen_closed();
            }
            let stack = ItemStack::new(3, &Item::DIAMOND);
            let item = NetworkItemStackDescriptor::from(&stack);
            player.inventory().main_inventory.write().unwrap()[0] = stack;
            let expected = expected_transfer_packet(&client, &destination, item)?;
            let slot_id = destination.slot_id;
            let swap = ItemStackRequestAction::Swap {
                slot1: slot(ContainerName::Inventory, 0),
                slot2: destination,
            };
            let reject = ItemStackRequestAction::Drop {
                count: 1,
                source: slot(ContainerName::Inventory, 0),
                randomly: false,
            };
            test_packets(&client).await;
            client.handle_item_stack_request(
                &player,
                SItemStackRequest {
                    requests: vec![ItemStackRequest {
                        request_id: VarInt(7),
                        actions: vec![swap, reject],
                        filter_strings: vec![],
                        filter_cause: 0,
                    }],
                },
            );
            let packets = test_packets(&client).await;
            let response = packets
                .iter()
                .position(|packet| {
                    VarUInt::read(&mut packet.as_ref()).unwrap().0 as i32
                        == CItemStackResponse::PACKET_ID
                })
                .unwrap();
            assert!(
                packets[response + 1..].contains(&expected),
                "missing correction for slot {slot_id}"
            );
        }
        server.shutdown().await;
        Ok(())
    }

    async fn assert_inventory_after_rejection(
        client: &BedrockClient,
        player: &Arc<Player>,
        expected_item: &'static Item,
        expected_count: u32,
        second: pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::net::bedrock::nethernet::test_packets;
        use pumpkin_protocol::{
            bedrock::{
                client::item_stack_response::CItemStackResponse,
                server::item_stack_request::{
                    ItemStackRequest, ItemStackRequestAction, SItemStackRequest,
                },
            },
            packet::Packet,
            serial::PacketRead,
        };
        test_packets(client).await;
        client.handle_item_stack_request(
            player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: VarInt(11),
                    actions: vec![
                        ItemStackRequestAction::CraftRecipe {
                            recipe_id: VarUInt(1),
                            repetitions: 1,
                        },
                        second,
                    ],
                    filter_strings: vec![],
                    filter_cause: 0,
                }],
            },
        );
        assert_eq!(player.inventory().count_item(expected_item), expected_count);
        let packets = test_packets(client).await;
        let response = packets
            .iter()
            .position(|packet| {
                let mut payload = packet.as_ref();
                VarUInt::read(&mut payload).unwrap().0 as i32 == CItemStackResponse::PACKET_ID
                    && VarUInt::read(&mut payload).unwrap().0 == 1
                    && u8::read(&mut payload).unwrap() == 1
            })
            .ok_or("missing error response")?;
        let expected = client.serialize_packet(&CInventoryContent {
            container_id: VarUInt(0),
            slots: player
                .inventory()
                .main_inventory
                .read()
                .unwrap()
                .iter()
                .map(NetworkItemStackDescriptor::from)
                .collect(),
            full_container_name: FullContainerName {
                container_name: ContainerName::Inventory,
                dynamic_id: None,
            },
            storage_item: NetworkItemStackDescriptor::default(),
        })?;
        assert!(
            packets[response + 1..].contains(&expected),
            "missing post-error inventory"
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_offer_selection_resends_payment_inventory()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_inventory::merchant::merchant_screen_handler::MerchantScreenHandler;
        use pumpkin_protocol::{
            bedrock::server::item_stack_request::ItemStackRequestAction,
            java::client::play::MerchantOffer,
        };
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let (client, player) = request_player(&server).await?;
        player.inventory().main_inventory.write().unwrap()[0] = ItemStack::new(9, &Item::EMERALD);
        let offer = MerchantOffer {
            base_cost_a: ItemStack::new(9, &Item::EMERALD).into(),
            output: ItemStack::new(1, &Item::BOOKSHELF).into(),
            cost_b: None,
            reward_exp: true,
            uses: 0,
            max_uses: 12,
            xp: 2,
            special_price: 0,
            price_multiplier: 0.05,
            demand: 0,
        };
        let handler = MerchantScreenHandler::new(
            1,
            player.inventory(),
            Arc::new(SimpleInventory::new(3)),
            vec![offer],
        );
        player.open_handled_screen_direct(
            Arc::new(Mutex::new(handler)),
            &pumpkin_util::text::TextComponent::text("Trade"),
        );
        let invalid = ItemStackRequestAction::CraftRecipe {
            recipe_id: VarUInt(2),
            repetitions: 1,
        };
        assert_inventory_after_rejection(&client, &player, &Item::EMERALD, 0, invalid).await?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_craft_resends_remainder_inventory() -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction;
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let (client, player) = request_player(&server).await?;
        let handler = CraftingTableScreenHandler::new(1, player.inventory(), None);
        let slots = &handler.get_behaviour().slots;
        slots[1].set_stack(ItemStack::new(2, &Item::HONEY_BOTTLE));
        slots[0].set_stack(ItemStack::EMPTY.clone());
        assert_eq!(slots[0].get_stack().item.id, Item::SUGAR.id);
        player.open_handled_screen_direct(
            Arc::new(Mutex::new(handler)),
            &pumpkin_util::text::TextComponent::text("Craft"),
        );
        let invalid = ItemStackRequestAction::Drop {
            count: 1,
            source: ItemStackRequestSlotInfo {
                container_name: FullContainerName {
                    container_name: ContainerName::Inventory,
                    dynamic_id: None,
                },
                slot_id: 8,
                stack_id: 0,
            },
            randomly: false,
        };
        assert_inventory_after_rejection(&client, &player, &Item::GLASS_BOTTLE, 1, invalid).await?;
        server.shutdown().await;
        Ok(())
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
