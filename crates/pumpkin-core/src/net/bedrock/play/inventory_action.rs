#[allow(clippy::wildcard_imports)]
use super::*;
use crate::block::placement::{PlacementSource, PlacementStates};
use crate::item::places_from_raycast;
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
        let protected_use = if let TransactionData::UseItem(data) = &packet.transaction_data
            && matches!(data.action_type.0, 0 | 1)
        {
            // The selected slot may already have changed since this prediction.
            let source = match (data.hand, data.hot_bar_slot.0) {
                (HandSlot::Mainhand, slot @ 0..=8) => {
                    PlacementSource::from_slot(player, slot as usize)
                }
                (HandSlot::Mainhand, _) => PlacementSource::capture(player, Hand::Right),
                (HandSlot::Offhand, _) => PlacementSource::capture(player, Hand::Left),
            };
            (data.action_type.0 == 0
                || places_from_raycast(source.stack.item)
                || places_from_raycast(descriptor_to_stack(&data.item_in_hand).item))
            .then_some(source)
        } else {
            None
        };
        let click_face = |face: u8| match face {
            0 => BlockDirection::Down,
            2 => BlockDirection::North,
            3 => BlockDirection::South,
            4 => BlockDirection::West,
            5 => BlockDirection::East,
            _ => BlockDirection::Up,
        };
        // A drop from another slot can run spawn listeners before the click is dispatched.
        let original_click = if let TransactionData::UseItem(data) = &packet.transaction_data
            && data.action_type.0 == 0
        {
            let world = player.world();
            let (block, clicked) = world.get_block_and_state_id(&data.block_position);
            let states = PlacementStates::capture(
                &world,
                data.block_position,
                click_face(data.block_face),
                clicked,
                protected_use
                    .as_ref()
                    .and_then(|source| Block::from_item_id(source.stack.item.id)),
            );
            let pot = if block == &Block::DECORATED_POT {
                world.get_block_entity(&data.block_position)
            } else {
                None
            };
            Some((world, states, pot))
        } else {
            None
        };
        let protected_slot = protected_use.as_ref().and_then(|source| {
            if source.slot == PlayerInventory::OFF_HAND_SLOT {
                map_bedrock_slot_to_screen_handler(WINDOW_ID_OFF_HAND, OFF_HAND_BEDROCK_SLOT)
            } else {
                map_bedrock_slot_to_screen_handler(WINDOW_ID_INVENTORY, source.slot as u32)
            }
        });
        // A stale packet may name the new location of the original hand in a drop or
        // container action. Reject its predictions before touching any of those slots.
        let stale_prediction = if let (Some(source), TransactionData::UseItem(data)) =
            (&protected_use, &packet.transaction_data)
        {
            // Several Java items share a Bedrock descriptor (e.g. stick and debug stick).
            // Compare what we sent, since the reverse mapping can choose a different item.
            let expected = NetworkItemDescriptor::from(&source.stack);
            let claimed = &data.item_in_hand;
            !source.is_current(player)
                || (data.action_type.0 == 1 && source.stack.is_empty())
                || source.stack.is_empty() != (claimed.id.0 == 0 || claimed.stack_size == 0)
                || (!source.stack.is_empty()
                    && (claimed.id != expected.id || claimed.aux_value != expected.aux_value))
                || network_id.map_or_else(
                    || data.item_in_hand.stack_size != u16::from(source.stack.item_count),
                    |id| id != source.stack.uid,
                )
                || (data.hand == HandSlot::Mainhand
                    && usize::try_from(data.hot_bar_slot.0).ok() != Some(source.slot))
        } else {
            false
        };
        let mut inventory_updated = stale_prediction
            && (!packet.actions.is_empty() || !packet.legacy_set_item_slots.is_empty());
        let mut legacy_slots = Vec::new();
        let result = u8::from(stale_prediction);

        if !stale_prediction && packet.actions.is_empty() && packet.legacy_request_id.0 != 0 {
            // Snapshot every requested slot before the first drop can move any stack.
            let mut drops = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let handler = player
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
                        && seen.insert(screen_slot)
                    {
                        let slot = handler.get_slot(screen_slot);
                        let stack = slot.get_cloned_stack();
                        if !stack.is_empty() {
                            let name = match mapped_window_id {
                                WINDOW_ID_OFF_HAND => ContainerName::Offhand,
                                WINDOW_ID_ARMOUR => ContainerName::Armor,
                                _ if legacy_slot.container_id == 28 => ContainerName::HotBar,
                                _ => ContainerName::Inventory,
                            };
                            drops.push((screen_slot, slot.get_index(), name, slot_id, stack));
                        }
                    }
                }
            }
            drop(handler);
            // Spawn and statistic listeners can reenter the screen handler or move the source.
            for (_, index, _, _, stack) in &drops {
                player.throw_item_with(stack.clone(), || {
                    inventory.update_slot_with(*index, |live| {
                        (live.uid == stack.uid && live.are_equal(stack))
                            .then(|| ItemStack::EMPTY.clone())
                    })
                });
            }
            let mut handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (screen_slot, index, container_name, slot_id, _) in drops {
                handler.set_received_stack(screen_slot, inventory.get_slot(index));
                legacy_slots.push((index, container_name, slot_id));
                inventory_updated = true;
            }
            handler.send_content_updates();
        }

        // Item descriptors in legacy actions are client claims; survival inventory changes go
        // through the validated `ItemStackRequest` path.
        let trust_client_items = !stale_prediction && player.gamemode.load() == GameMode::Creative;
        let mut creative_slots = std::collections::HashMap::new();
        if trust_client_items && !packet.actions.is_empty() {
            let handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for action in &packet.actions {
                if let Some(window) = action.window_id
                    && let Some(slot) =
                        map_bedrock_slot_to_screen_handler(window, action.inventory_slot)
                    && Some(slot) != protected_slot
                {
                    creative_slots.entry(slot).or_insert_with(|| {
                        let slot = handler.get_slot(slot);
                        (slot.get_index(), slot.get_cloned_stack())
                    });
                }
            }
        }
        for action in packet.actions.iter().filter(|_| trust_client_items) {
            use pumpkin_protocol::bedrock::server::inventory_transaction::InventoryActionSource;
            if player.gamemode.load() != GameMode::Creative {
                inventory_updated = true;
                break;
            }
            let source_type = InventoryActionSource::from(action.source_type);
            if source_type == InventoryActionSource::World {
                let old_stack = descriptor_to_stack(&action.old_item);
                let new_stack = descriptor_to_stack(&action.new_item);
                if old_stack.is_empty() && !new_stack.is_empty() {
                    player.throw_item_with(new_stack, || {
                        player.gamemode.load() == GameMode::Creative
                    });
                }
            } else if let Some(window_id) = action.window_id {
                if let Some(screen_slot) =
                    map_bedrock_slot_to_screen_handler(window_id, action.inventory_slot)
                    && let Some((index, expected)) = creative_slots.get_mut(&screen_slot)
                {
                    // Advance the snapshot only for our own writes, never for a listener's edit.
                    let next = descriptor_to_stack(&action.new_item);
                    let applied = player.gamemode.load() == GameMode::Creative
                        && inventory.update_slot_with(*index, |live| {
                            (live.uid == expected.uid && live.are_equal(expected))
                                .then(|| next.clone())
                        });
                    let current = inventory.get_slot(*index);
                    if !applied || !expected.are_equal(&current) {
                        player.sync_screen_slot_equipment(screen_slot, &current);
                    }
                    if applied {
                        *expected = next;
                    }
                    let mut handler = player
                        .player_screen_handler
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    handler.set_received_stack(screen_slot, current);
                    handler.send_content_updates();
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
                let face = click_face(data.block_face);
                let world = original_click
                    .as_ref()
                    .map_or_else(|| player.world(), |(world, _, _)| world.clone());
                let (block, clicked_state) = world.get_block_and_state_id(&data.block_position);
                let Some(server) = world.server.upgrade() else {
                    return;
                };

                let captured = original_click.as_ref().map(|(_, states, _)| *states);
                let repair_prediction = || {
                    let clicked = data.block_position;
                    if !crate::world::World::is_valid(clicked) {
                        return;
                    }
                    if let Some(states) = captured {
                        states.refresh_cells(&world, clicked, face);
                    }
                    // The two cells can be in chunks at different stages of delivery.
                    for position in [clicked, clicked.offset(face.to_offset())] {
                        if data.client_prediction == 1
                            && Arc::ptr_eq(&world, &player.world())
                            && player.can_interact_with_block_at(&position, 1.0)
                            && player.has_received_chunk_at(position)
                        {
                            player.sync_block_state(&world, position);
                        }
                    }
                };
                let reject_use = |source: &PlacementSource| {
                    repair_prediction();
                    source.sync(player);
                };
                if let Some(source) = &protected_use
                    && !Arc::ptr_eq(&world, &player.world())
                {
                    reject_use(source);
                    break 'use_item;
                }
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
                    if let Some(source) = &protected_use {
                        reject_use(source);
                    }
                    break 'use_item;
                }

                if let Some(source) = &protected_use
                    && let Some((_, states, original_pot)) = original_click
                {
                    // Click block

                    let hand = match data.hand {
                        HandSlot::Mainhand => Hand::Right,
                        HandSlot::Offhand => Hand::Left,
                    };
                    let equipment_slot = crate::entity::hand_equipment_slot(hand);
                    if stale_prediction
                        || clicked_state != states.clicked
                        || !source.is_current(player)
                    {
                        reject_use(source);
                        break 'use_item;
                    }
                    let mut held_item = source.stack.clone();
                    let Some(result) = server.block_registry.use_with_item_at(
                        crate::block::UseWithItemArgs {
                            block,
                            player,
                            position: &data.block_position,
                            hit: &BlockHitResult {
                                face: &face,
                                cursor_pos: &data.click_position,
                            },
                            item_stack: &mut held_item,
                            equipment_slot: &equipment_slot,
                            server: &server,
                            world: &world,
                        },
                        source,
                        clicked_state,
                        original_pot.as_ref(),
                    ) else {
                        reject_use(source);
                        break 'use_item;
                    };

                    let finish_use = |after: &ItemStack| {
                        // Transferring a tool leaves its item at zero count. Only breakage clears it.
                        if source.stack.is_damageable()
                            && after.item == &Item::AIR
                            && Player::used_hand_stack(
                                &inventory.get_slot(source.slot),
                                &source.stack,
                                after,
                            )
                            .is_some_and(|stack| stack.is_empty())
                        {
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Broken,
                                i32::from(source.stack.item.id),
                                1,
                            );
                            player.world().send_entity_status(
                                player.get_entity(),
                                crate::entity::equipment_break_status(&equipment_slot),
                                ActorEventID::None,
                            );
                        }
                        player.commit_used_hand_stack(source.slot, &source.stack, after);
                        source.sync(player);
                    };
                    if result.consumes_action() {
                        finish_use(&held_item);
                        break 'use_item;
                    }

                    let can_continue = || {
                        source.is_current(player)
                            && world.get_block_state_id_if_loaded(&data.block_position)
                                == Some(clicked_state)
                    };
                    let reconcile_pass = |stack: &ItemStack| {
                        if source.can_reconcile_pass(player, stack) {
                            finish_use(stack);
                        } else {
                            source.sync(player);
                        }
                    };
                    let finish_pass = |stack: &ItemStack| {
                        repair_prediction();
                        reconcile_pass(stack);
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
                            reconcile_pass(&held_item);
                            break 'use_item;
                        }
                    }

                    if !can_continue() || (held_item.is_empty() && !source.stack.is_empty()) {
                        finish_pass(&held_item);
                        break 'use_item;
                    }
                    let server_held = &source.stack;
                    if !server_held.is_empty()
                        && server_held
                            .item
                            .has_built_in_tag(&tag::Item::MINECRAFT_BOATS)
                    {
                        // A block callback can edit the working copy without touching the live hand.
                        if !source.matches_stack(&held_item) {
                            finish_pass(&held_item);
                            break 'use_item;
                        }
                        // Bedrock also sends ClickBlock when placing a boat on a block.
                        if Arc::ptr_eq(&world, &player.world()) {
                            server.item_registry.on_use_from(
                                server_held,
                                player,
                                player.rotation(),
                                hand,
                                Some(source),
                            );
                        }
                    } else {
                        let mut stack = held_item;
                        let used_item = stack.item;
                        let record_use = !stack.is_empty()
                            && server
                                .item_registry
                                .should_record_use_on(used_item, || block);
                        let defer_item_stat = record_use
                            && (source.is_placement_item()
                                || Block::from_item_id(used_item.id).is_some());
                        if record_use && !defer_item_stat {
                            crate::item::record_item_use(player, used_item);
                            if !can_continue() {
                                finish_pass(&stack);
                                break 'use_item;
                            }
                        }
                        // A statistic handler may have moved the player to another world.
                        if !stack.is_empty() && Arc::ptr_eq(&world, &player.world()) {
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

                            if should_try_block_placement(&item_result) {
                                let Some(placed_block) = Block::from_item_id(stack.item.id)
                                    .filter(|_| !stack.is_empty())
                                else {
                                    finish_pass(&stack);
                                    break 'use_item;
                                };
                                if !can_continue() || !source.matches_stack(&stack) {
                                    reject_use(source);
                                    break 'use_item;
                                }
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
                                    Some((source, states)),
                                );
                                if let Ok(Some(commit)) = placement_result {
                                    if defer_item_stat {
                                        crate::item::record_item_use(player, used_item);
                                    }
                                    states.refresh_after_placement(
                                        &world,
                                        data.block_position,
                                        face,
                                        commit,
                                    );
                                    source.sync(player);
                                } else {
                                    reject_use(source);
                                }
                            } else if item_result.consumes_action() {
                                if defer_item_stat
                                    && matches!(
                                        item_result,
                                        BlockActionResult::Success
                                            | BlockActionResult::SuccessServer
                                    )
                                {
                                    crate::item::record_item_use(player, used_item);
                                }
                                finish_use(&stack);
                            } else {
                                finish_pass(&stack);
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
                    if let Some(source) = &protected_use
                        && (stale_prediction || !source.is_current(player))
                    {
                        source.sync(player);
                        break 'use_item;
                    }
                    let mut held = player.inventory().get_stack_in_hand(hand);
                    if protected_use.is_none() && places_from_raycast(held.item) {
                        PlacementSource::capture(player, hand).sync(player);
                        break 'use_item;
                    }
                    if trust_client_items
                        && player.gamemode.load() == GameMode::Creative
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

                    if !places_from_raycast(held.item) {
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
                            server.item_registry.on_use_from(&stack_for_use, player, player.rotation(), hand, protected_use.as_ref());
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
                                .use_on_entity(&mut stack, player, &event.target);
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
                // Placement listeners may have moved the hand into a just-emptied slot.
                let mut updates = Vec::new();
                for (index, container_name, slot_id) in legacy_slots {
                    record_update(
                        &mut updates,
                        FullContainerName {
                            container_name,
                            dynamic_id: None,
                        },
                        slot_id,
                        &inventory.get_slot(index),
                    );
                }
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
