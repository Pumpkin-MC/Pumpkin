#[allow(clippy::wildcard_imports)]
use super::*;
use crate::block::placement::PlacementSource;
use crate::item::registry::should_try_block_placement;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, item::Item};
use pumpkin_protocol::bedrock::server::inventory_transaction::HandSlot;

impl BedrockClient {
    fn correct_rejected_food_use(&self, player: &Player) {
        // Holding use can repeat rejected transactions. Limit prediction corrections
        // to every 20 ticks, without indefinitely trusting a previously sent snapshot.
        const CORRECTION_INTERVAL_TICKS: i32 = 20;
        let tick = player.tick_counter.load(Ordering::Relaxed);
        let recently_corrected = self.last_food_rejection_tick.load().is_some_and(|last| {
            tick >= last && tick.saturating_sub(last) < CORRECTION_INTERVAL_TICKS
        });
        let has_active_use = player
            .living_entity
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        if recently_corrected && !has_active_use {
            return;
        }
        if player.has_client_loaded() {
            self.last_food_rejection_tick.store(Some(tick));
        }
        player.living_entity.clear_active_hand();
        player.send_health();
    }

    pub fn handle_inventory_action(&self, player: &Arc<Player>, packet: SInventoryTransaction) {
        self.handle_inventory_action_with_id(player, packet, None);
    }

    #[allow(clippy::too_many_lines, clippy::collapsible_if, clippy::unreachable)]
    pub(crate) fn handle_inventory_action_with_id(
        &self,
        player: &Arc<Player>,
        packet: SInventoryTransaction,
        network_id: Option<NonZero<i32>>,
    ) {
        tracing::debug!("handle_inventory_action: packet={:?}", packet);
        let inventory = player.inventory();
        let placement = if let TransactionData::UseItem(data) = &packet.transaction_data
            && data.action_type.0 == 0
        {
            // The selected slot may already have changed since this prediction.
            let source = match (data.hand, data.hot_bar_slot.0) {
                (HandSlot::Mainhand, slot @ 0..=8) => {
                    PlacementSource::from_slot(player, slot as usize)
                }
                (HandSlot::Mainhand, _) => PlacementSource::capture(player, Hand::Right),
                (HandSlot::Offhand, _) => PlacementSource::capture(player, Hand::Left),
            };
            let claimed = descriptor_to_stack(&data.item_in_hand);
            let is_block = [&source.stack, &claimed]
                .into_iter()
                .any(|stack| !stack.is_empty() && Block::from_item_id(stack.item.id).is_some());
            is_block.then_some(source)
        } else {
            None
        };
        let protected_slot = placement.as_ref().and_then(|source| {
            if source.slot == PlayerInventory::OFF_HAND_SLOT {
                map_bedrock_slot_to_screen_handler(WINDOW_ID_OFF_HAND, OFF_HAND_BEDROCK_SLOT)
            } else {
                map_bedrock_slot_to_screen_handler(WINDOW_ID_INVENTORY, source.slot as u32)
            }
        });
        let mut inventory_updated = false;
        let mut updates = Vec::new();
        let result = 0u8;

        if packet.actions.is_empty() && packet.legacy_request_id.0 != 0 {
            let mut player_screen_handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for legacy_slot in &packet.legacy_set_item_slots {
                // Legacy slots may name the container instead of its id
                let mapped_window_id = match i32::from(legacy_slot.container_id) {
                    28 | 29 => WINDOW_ID_INVENTORY, // HotBar or Inventory
                    6 | WINDOW_ID_ARMOUR => WINDOW_ID_ARMOUR,
                    34 | WINDOW_ID_OFF_HAND => WINDOW_ID_OFF_HAND,
                    other => other,
                };
                for &slot_id in &legacy_slot.slots {
                    if let Some(screen_slot) =
                        map_bedrock_slot_to_screen_handler(mapped_window_id, slot_id as u32)
                        && Some(screen_slot) != protected_slot
                    {
                        let current_stack = player_screen_handler
                            .get_slot(screen_slot)
                            .get_cloned_stack();
                        if !current_stack.is_empty() {
                            player.drop_item(current_stack);

                            player_screen_handler
                                .get_slot(screen_slot)
                                .set_stack(ItemStack::EMPTY.clone());
                            player_screen_handler
                                .set_received_stack(screen_slot, ItemStack::EMPTY.clone());

                            record_update(
                                &mut updates,
                                FullContainerName {
                                    container_name: match legacy_slot.container_id {
                                        28 => ContainerName::HotBar,
                                        _ => ContainerName::Inventory,
                                    },
                                    dynamic_id: None,
                                },
                                slot_id,
                                ItemStack::EMPTY,
                            );
                            inventory_updated = true;
                        }
                    }
                }
            }
            player_screen_handler.send_content_updates();
            drop(player_screen_handler);
        }

        // Item descriptors in legacy actions are client claims; survival inventory changes go
        // through the validated `ItemStackRequest` path.
        let trust_client_items = player.gamemode.load() == GameMode::Creative;
        for action in packet.actions.iter().filter(|_| trust_client_items) {
            use pumpkin_protocol::bedrock::server::inventory_transaction::InventoryActionSource;
            let source_type = InventoryActionSource::from(action.source_type);
            if source_type == InventoryActionSource::World {
                let old_stack = descriptor_to_stack(&action.old_item);
                let new_stack = descriptor_to_stack(&action.new_item);
                if old_stack.is_empty() && !new_stack.is_empty() {
                    player.drop_item(new_stack);
                }
            } else if let Some(window_id) = action.window_id {
                if let Some(screen_slot) =
                    map_bedrock_slot_to_screen_handler(window_id, action.inventory_slot)
                    && Some(screen_slot) != protected_slot
                {
                    let item_stack = descriptor_to_stack(&action.new_item);

                    let mut player_screen_handler = player
                        .player_screen_handler
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);

                    let is_armor_equipped = player_screen_handler
                        .get_slot(screen_slot)
                        .get_stack()
                        .are_equal(&item_stack);

                    if !is_armor_equipped {
                        player.sync_screen_slot_equipment(screen_slot, &item_stack);
                    }

                    player_screen_handler
                        .get_slot(screen_slot)
                        .set_stack(item_stack.clone());
                    player_screen_handler.set_received_stack(screen_slot, item_stack);
                    player_screen_handler.send_content_updates();
                    drop(player_screen_handler);

                    inventory_updated = true;
                }
            }
        }

        if inventory_updated {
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

        match packet.transaction_data {
            TransactionData::Normal(_data) => {
                // Actions are already applied to the inventory screen handler above.
            }
            TransactionData::Mismatch(_data) => {
                // Actions are already applied to the inventory screen handler above.
            }
            TransactionData::UseItem(data) => 'use_item: {
                let face = match data.block_face {
                    0 => BlockDirection::Down,
                    2 => BlockDirection::North,
                    3 => BlockDirection::South,
                    4 => BlockDirection::West,
                    5 => BlockDirection::East,
                    _ => BlockDirection::Up,
                };
                let world = player.world();
                let block = world.get_block(&data.block_position);
                let Some(server) = world.server.upgrade() else {
                    return;
                };

                if player.gamemode.load() == GameMode::Spectator {
                    if let Some(factory) = server.block_registry.get_screen_handler_factory(
                        block,
                        player,
                        &data.block_position,
                        &server,
                        &world,
                    ) {
                        player.open_handled_screen(factory.as_ref(), Some(data.block_position));
                    }
                    if let Some(source) = &placement {
                        source.sync(player);
                    }
                    break 'use_item;
                }

                if data.action_type.0 == 0 {
                    // Click block
                    let client_stack = descriptor_to_stack(&data.item_in_hand);

                    let reject_placement = |source: &PlacementSource| {
                        if data.client_prediction == 1 {
                            player.sync_block_state(&world, data.block_position);
                            player.sync_block_state(
                                &world,
                                data.block_position.offset(face.to_offset()),
                            );
                        }
                        source.sync(player);
                    };
                    let (hand, equipment_slot) =
                        if placement.is_some() && data.hand == HandSlot::Offhand {
                            (Hand::Left, EquipmentSlot::OFF_HAND)
                        } else {
                            (Hand::Right, EquipmentSlot::MAIN_HAND)
                        };
                    let mut held_item = if let Some(source) = &placement {
                        if !source.is_current(player)
                            || source.stack.is_empty()
                            || client_stack.item.id != source.stack.item.id
                            || network_id.is_some_and(|id| id != source.stack.uid)
                            || (data.hand == HandSlot::Mainhand
                                && usize::try_from(data.hot_bar_slot.0).ok() != Some(source.slot))
                        {
                            reject_placement(source);
                            break 'use_item;
                        }
                        source.stack.clone()
                    } else {
                        let held = inventory.held_item();
                        if !client_stack.is_empty()
                            && (held.is_empty() || held.item.id != client_stack.item.id)
                        {
                            client_stack
                        } else {
                            held
                        }
                    };

                    let before_use = held_item.clone();
                    let result = server.block_registry.use_with_item(
                        block,
                        player,
                        &data.block_position,
                        &BlockHitResult {
                            face: &face,
                            cursor_pos: &data.click_position,
                        },
                        &mut held_item,
                        &equipment_slot,
                        &server,
                        &world,
                    );

                    if result.consumes_action() {
                        if let Some(source) = &placement {
                            if !held_item.are_equal(&source.stack) {
                                let _ = inventory.replace_slot_if_same(
                                    source.slot,
                                    &source.stack,
                                    held_item,
                                );
                            }
                            source.sync(player);
                            break 'use_item;
                        }
                        let inventory = player.inventory();
                        let selected = inventory.get_selected_slot() as usize;
                        let used = || {
                            Player::used_hand_stack(
                                &inventory.get_stack(selected),
                                &before_use,
                                &held_item,
                            )
                        };
                        if let Some(used_stack) = used() {
                            if before_use.is_damageable()
                                && used_stack.is_empty()
                                && held_item.item == &Item::AIR
                            {
                                player.increment_stat(
                                    pumpkin_data::statistic::StatisticCategory::Broken,
                                    i32::from(before_use.item.id),
                                    1,
                                );
                                player.world().send_entity_status(
                                    player.get_entity(),
                                    crate::entity::equipment_break_status(
                                        &EquipmentSlot::MAIN_HAND,
                                    ),
                                    ActorEventID::None,
                                );
                            }
                            // the Broken statistic event may change the slot
                            if let Some(used_stack) = used() {
                                inventory.set_stack(selected, used_stack.clone());
                                player.sync_hand_slot(selected, used_stack);
                            }
                        }
                        return;
                    }

                    let can_continue = || {
                        placement.as_ref().is_none_or(|source| {
                            source.is_current(player)
                                && world.get_block(&data.block_position) == block
                        })
                    };
                    if matches!(result, BlockActionResult::PassToDefaultBlockAction)
                        && hand == Hand::Right
                        && can_continue()
                    {
                        if !Arc::ptr_eq(&player.world(), &world) {
                            return;
                        }
                        let result = server.block_registry.on_use(
                            block,
                            player,
                            &data.block_position,
                            &BlockHitResult {
                                face: &face,
                                cursor_pos: &data.click_position,
                            },
                            &server,
                            &world,
                        );

                        if result.consumes_action() {
                            if let Some(source) = &placement {
                                source.sync(player);
                            }
                            break 'use_item;
                        }
                    }

                    if let Some(source) = &placement
                        && !can_continue()
                    {
                        reject_placement(source);
                        break 'use_item;
                    }
                    let server_held = inventory.get_stack_in_hand(hand);
                    if !server_held.is_empty()
                        && server_held.item.has_tag(&tag::Item::MINECRAFT_BOATS)
                    {
                        // Bedrock sends ClickBlock (not ClickAir) when placing a boat on a block.
                        if Arc::ptr_eq(&world, &player.world()) {
                            server
                                .item_registry
                                .on_use(&server_held, player, Hand::Right);
                        }
                    } else {
                        let mut stack = held_item;
                        // TODO: vanilla ItemStack.useOn awards ITEM_USED after Item.useOn, only on a successful item interaction
                        if !stack.is_empty()
                            && server
                                .item_registry
                                .should_record_use_on(stack.item, || block)
                        {
                            crate::item::record_item_use(player, stack.item);
                            if let Some(source) = &placement
                                && !can_continue()
                            {
                                reject_placement(source);
                                break 'use_item;
                            }
                            stack = inventory.get_stack_in_hand(hand);
                        }
                        // A statistic handler may have moved the player to another world.
                        if !stack.is_empty() && Arc::ptr_eq(&world, &player.world()) {
                            let item_id = stack.item.id;
                            let before = stack.clone();
                            let slot_index = player.inventory().get_selected_slot() as usize;
                            // TODO: reject unloaded target (get_block_state_id_if_loaded), teleport may unload it
                            // block handlers may change it
                            let block = world.get_block(&data.block_position);
                            let item_result = server.item_registry.use_on_block_with_hand(
                                &mut stack,
                                player,
                                data.block_position,
                                face,
                                data.click_position,
                                block,
                                &server,
                                hand,
                            );

                            if let Some(source) = &placement {
                                if should_try_block_placement(&item_result)
                                    && can_continue()
                                    && stack.are_equal(&source.stack)
                                    && let Some(placed_block) = Block::from_item_id(stack.item.id)
                                {
                                    let place_context = crate::block::BlockPlaceContext {
                                        clicked_pos: data.block_position,
                                        clicked_face: face,
                                        cursor_pos: data.click_position,
                                    };
                                    let placement_result = server.block_registry.place_block_from(
                                        player,
                                        placed_block,
                                        &server,
                                        &place_context,
                                        &source.stack,
                                        Some(source),
                                    );
                                    if !matches!(placement_result, Ok(Some(_))) {
                                        reject_placement(source);
                                        break 'use_item;
                                    }
                                } else if !item_result.consumes_action() {
                                    reject_placement(source);
                                    break 'use_item;
                                } else if !stack.are_equal(&before) {
                                    let _ =
                                        inventory.replace_slot_if_same(source.slot, &before, stack);
                                }
                                source.sync(player);
                                break 'use_item;
                            }
                            let inventory = player.inventory();
                            let used = || {
                                Player::used_hand_stack(
                                    &inventory.get_stack(slot_index),
                                    &before,
                                    &stack,
                                )
                            };
                            if let Some(used_stack) = used() {
                                if before.is_damageable() && used_stack.is_empty() {
                                    player.increment_stat(
                                        pumpkin_data::statistic::StatisticCategory::Broken,
                                        item_id as i32,
                                        1,
                                    );
                                    player.world().send_entity_status(
                                        player.get_entity(),
                                        crate::entity::equipment_break_status(
                                            &EquipmentSlot::MAIN_HAND,
                                        ),
                                        ActorEventID::None,
                                    );
                                }
                                // the Broken statistic event may change the slot
                                if let Some(used_stack) = used() {
                                    inventory.set_stack(slot_index, used_stack);
                                }
                            }
                        }
                    }
                } else if data.action_type.0 == 1 {
                    // Click air / Use item
                    let client_stack = descriptor_to_stack(&data.item_in_hand);

                    let hand = match data.hand {
                        HandSlot::Mainhand => Hand::Right,
                        HandSlot::Offhand => Hand::Left,
                    };
                    let mut held = player.inventory().get_stack_in_hand(hand);
                    if trust_client_items
                        && !client_stack.is_empty()
                        && (held.is_empty() || held.item.id != client_stack.item.id)
                    {
                        held = client_stack;
                        player.inventory().set_stack_in_hand(hand, held.clone());
                    }
                    if !held.is_empty() {
                        crate::item::record_item_use(player, held.item);
                    }

                    let event = PlayerInteractEvent::new(
                        player,
                        InteractAction::RightClickAir,
                        &pumpkin_data::Block::AIR,
                        None,
                        None,
                        hand,
                    );

                    let stack_for_use = held.clone();

                    {
                        let mut cooldown_active = false;
                        if let Some(cooldown) = held.get_use_cooldown() {
                            let group = cooldown
                                .cooldown_group
                                .clone()
                                .unwrap_or_else(|| held.item.registry_key.to_string());
                            if player.is_on_cooldown(&group) {
                                cooldown_active = true;
                            }
                        }

                        if !cooldown_active {
                            // Bedrock can repeat click-air while using an item. Do not
                            // restart its server-side use timer on these timed inputs.
                            let already_using =
                                player.living_entity.item_use_time.load(Ordering::Relaxed) > 0
                                    && player
                                        .living_entity
                                        .item_in_use
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .as_ref()
                                        .is_some_and(|item| {
                                            item.are_items_and_components_equal(&held)
                                        });
                            if !already_using
                                && held.get_data_component::<ConsumableImpl>().is_some()
                            {
                                if held
                                    .get_data_component::<FoodImpl>()
                                    .is_none_or(|food| player.can_eat(food.can_always_eat))
                                {
                                    player.living_entity.set_active_hand(
                                        hand,
                                        held.clone(),
                                        held.get_max_use_time(),
                                    );
                                } else {
                                    // Correct predicted eating when the server's food
                                    // level is already full, even if it has not changed.
                                    self.correct_rejected_food_use(player);
                                }
                            }
                            if let Some(equippable) = held.get_data_component::<EquippableImpl>() {
                                let should_change = {
                                    let inventory = player.inventory();
                                    let equipment_guard = inventory
                                        .entity_equipment
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    let current_equipped = equipment_guard.get(equippable.slot);
                                    !current_equipped.are_items_and_components_equal(&held)
                                };
                                if should_change {
                                    player.enqueue_equipment_change(equippable.slot, &held);

                                    let inventory = player.inventory();
                                    let mut equipment_guard = inventory
                                        .entity_equipment
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    let equip_item = equipment_guard
                                        .equipment
                                        .entry(equippable.slot.clone())
                                        .or_insert_with(|| ItemStack::EMPTY.clone());
                                    if equip_item.is_empty() {
                                        *equip_item = held.clone();
                                        held.decrement_unless_creative(player.gamemode.load(), 1);
                                    } else {
                                        let old_held = held.clone();
                                        held = equip_item.clone();
                                        *equip_item = old_held;
                                    }
                                    drop(equipment_guard);
                                    player.inventory().set_stack_in_hand(hand, held.clone());
                                }
                            }
                        }
                    }

                    send_cancellable_blocking! {{
                        &server;
                        event;
                        'after: {
                            server.item_registry.on_use(&stack_for_use, player, hand);
                        }
                    }}
                }
            }
            TransactionData::UseItemOnEntity(data) => {
                let action = match data.action_type.0 {
                    // Bedrock does not distinguish an entity hit position here. ItemInteract is
                    // therefore exposed as the general Interact action rather than InteractAt.
                    0 | 2 => ActionType::Interact,
                    1 => ActionType::Attack,
                    action => {
                        tracing::warn!("invalid UseItemOnEntity action type {action}");
                        return;
                    }
                };
                let Ok(target_runtime_id) = i32::try_from(data.target_entity_runtime_id.0) else {
                    tracing::warn!(
                        "invalid UseItemOnEntity target runtime ID {}",
                        data.target_entity_runtime_id.0
                    );
                    return;
                };

                let world = player.world();
                let Some(target) = world.get_entity_by_id(target_runtime_id) else {
                    return;
                };
                if !player.can_interact_with_entity(target.as_ref(), 1.0) {
                    return;
                }
                let Some(server) = world.server.upgrade() else {
                    return;
                };

                let mut event = PlayerInteractEntityEvent::new(
                    player,
                    target.clone(),
                    action,
                    None,
                    player.get_entity().is_sneaking(),
                );
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled || event.target.get_entity().is_removed() {
                    return;
                }

                match event.action {
                    ActionType::Interact | ActionType::InteractAt => {
                        let mut stack = player.inventory().held_item();
                        let item_id = stack.item.id;
                        let before = stack.clone();
                        let native_interaction = event.target.interact_with_hand(
                            player,
                            &mut stack,
                            pumpkin_util::Hand::Right,
                        );
                        if !native_interaction
                            .unwrap_or_else(|| event.target.interact(player, &mut stack))
                        {
                            server
                                .item_registry
                                .use_on_entity(&mut stack, player, event.target);
                        }
                        if native_interaction.is_none() && !stack.are_equal(&before) {
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Used,
                                item_id as i32,
                                1,
                            );
                            if before.is_damageable() && stack.is_empty() {
                                player.increment_stat(
                                    pumpkin_data::statistic::StatisticCategory::Broken,
                                    item_id as i32,
                                    1,
                                );
                                player.world().send_entity_status(
                                    player.get_entity(),
                                    crate::entity::equipment_break_status(
                                        &EquipmentSlot::MAIN_HAND,
                                    ),
                                    ActorEventID::None,
                                );
                            }
                        }
                        // TODO: interaction and statistic listeners may change the hand, this write-back overwrites it
                        player.inventory().set_held_item(stack);
                    }
                    ActionType::Attack => player.attack(&event.target),
                }
            }
            TransactionData::ReleaseItem(_data) => {
                let item_in_use = player
                    .living_entity
                    .item_in_use
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                if let Some(stack) = item_in_use {
                    let Some(server) = player.world().server.upgrade() else {
                        return;
                    };
                    server.item_registry.on_stopped_using(&stack, player);
                }
                player.living_entity.clear_active_hand();
            }
        }

        if packet.legacy_request_id.0 != 0 {
            use pumpkin_protocol::bedrock::client::item_stack_response::{
                CItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponseInfo,
                ItemStackResponseSlotInfo,
            };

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
                            full_container_name: update.container_name.clone(),
                            slots: vec![slot_info],
                        });
                    }
                }
            }

            self.try_enqueue_client_packet(&CItemStackResponse {
                responses: vec![ItemStackResponseInfo {
                    result,
                    client_request_id: packet.legacy_request_id,
                    containers: container_infos,
                }],
            });
        }
    }
}
