use super::item_stack_request::SlotUpdate;
#[allow(clippy::wildcard_imports)]
use super::*;
use crate::block::registry::BlockPlacementCommit;
use crate::item::registry::should_try_block_placement;
use crate::world::World;
use pumpkin_data::Block;
use pumpkin_protocol::bedrock::server::inventory_transaction::{HandSlot, UseItemTransactionData};

struct BoatBlockClick<'a> {
    player: &'a Arc<Player>,
    server: &'a Arc<Server>,
    world: &'a Arc<World>,
    data: &'a UseItemTransactionData,
    slot_type: EquipmentSlot,
    slot: usize,
    source: ItemStack,
}

impl BoatBlockClick<'_> {
    fn source_slot_is_current(&self) -> bool {
        let inventory = self.player.inventory();
        let current = inventory.get_slot(self.slot);
        inventory.equipment_slot_index(&self.slot_type) == Some(self.slot)
            && current.uid == self.source.uid
            && current.are_equal(&self.source)
    }

    fn handle(&self, held_boat: bool) -> bool {
        let Self {
            player,
            server,
            world,
            data,
            slot_type,
            source,
            ..
        } = self;
        let position = &data.block_position;
        if !crate::net::vehicle_block_interaction_is_current(player, world, position) {
            return false;
        }
        let block = world.get_block(position);
        let source_is_current = || {
            crate::net::vehicle_block_interaction_is_current(player, world, position)
                && self.source_slot_is_current()
                && world.get_block(position) == block
        };
        let event = PlayerInteractEvent::new(
            player,
            InteractAction::RightClickBlock,
            block,
            Some(*position),
        );
        let event = server.plugin_manager.fire_blocking(server, event);
        if event.cancelled || !source_is_current() {
            return false;
        }
        if player.gamemode.load() == GameMode::Spectator {
            return server
                .block_registry
                .get_screen_handler_factory(block, player, position, server, world)
                .is_some_and(|factory| {
                    player
                        .open_handled_screen(factory.as_ref(), Some(*position))
                        .is_some()
                });
        }

        let face = BedrockClient::interaction_face(data.block_face);
        let hit = BlockHitResult {
            face: &face,
            cursor_pos: &data.click_position,
        };
        let mut held = source.clone();
        let result = server.block_registry.use_with_item(
            block, player, position, &hit, &mut held, slot_type, server, world,
        );
        if result.consumes_action() {
            self.publish_source_update(held);
            return true;
        }
        if matches!(result, BlockActionResult::PassToDefaultBlockAction)
            && server
                .block_registry
                .on_use(block, player, position, &hit, server, world)
                .consumes_action()
        {
            return true;
        }

        // A boat places via the air-use transaction. The offhand may still have an
        // ordinary item to use on this block when the boat is in the main hand.
        if held_boat || held.is_empty() || !source_is_current() {
            return false;
        }
        self.use_offhand_item(held, block, face, source_is_current)
    }

    fn use_offhand_item(
        &self,
        mut held: ItemStack,
        block: &Block,
        face: BlockDirection,
        source_is_current: impl Fn() -> bool,
    ) -> bool {
        let Self {
            player,
            server,
            world,
            data,
            slot,
            source,
            ..
        } = self;
        let position = &data.block_position;
        let mode = player.gamemode.load();
        let placement_is_current = || {
            player.gamemode.load() == mode
                && mode != GameMode::Spectator
                && source_is_current()
                && crate::net::vehicle_block_use_is_eligible(player, world, position)
        };
        if !placement_is_current() {
            return false;
        }

        let result = server.item_registry.use_on_block(
            &mut held,
            player,
            *position,
            face,
            data.click_position,
            block,
            server,
        );
        let consumed = if should_try_block_placement(&result)
            && let Some(placed_block) = Block::from_item_id(held.item.id)
        {
            let request = pumpkin_protocol::java::server::play::SUseItemOn {
                hand: VarInt(1),
                position: *position,
                face: VarInt(i32::from(data.block_face)),
                cursor_pos: data.click_position,
                inside_block: false,
                is_against_world_border: false,
                sequence: VarInt(0),
            };
            held.decrement_unless_creative(mode, 1);
            let inventory = player.inventory();
            let changed = !held.are_equal(source);
            let commit = || {
                self.source_slot_is_current()
                    && (!changed || inventory.replace_slot_if_same(*slot, source, held.clone()))
            };
            let placed = matches!(
                server.block_registry.place_block_with_commit(
                    player,
                    placed_block,
                    server,
                    &request,
                    *position,
                    face,
                    Some(BlockPlacementCommit {
                        validate: &placement_is_current,
                        commit_item: &commit,
                    }),
                ),
                Ok(Some(_)),
            );
            if placed && changed {
                player.sync_hand_slot(*slot, inventory.get_slot(*slot));
            }
            placed
        } else if result.consumes_action() {
            self.publish_source_update(held);
            true
        } else {
            false
        };

        if consumed {
            player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Used,
                i32::from(source.item.id),
                1,
            );
        }
        consumed
    }

    fn publish_source_update(&self, held: ItemStack) {
        if !held.are_equal(&self.source)
            && self
                .player
                .inventory()
                .replace_slot_if_same(self.slot, &self.source, held.clone())
        {
            self.player.sync_hand_slot(self.slot, held);
        }
    }
}

impl BedrockClient {
    fn handle_boat_transaction(
        player: &Arc<Player>,
        data: &UseItemTransactionData,
    ) -> Option<bool> {
        if !matches!(data.action_type.0, 0 | 1) {
            return None;
        }
        let world = player.world();
        let server = world.server.upgrade()?;
        let hand = match data.hand {
            HandSlot::Mainhand => Hand::Right,
            HandSlot::Offhand => Hand::Left,
        };
        let inventory = player.inventory();
        let slot_type = crate::entity::hand_equipment_slot(hand);
        let slot = inventory.equipment_slot_index(&slot_type)?;
        let held = inventory.get_slot(slot);
        let descriptor = descriptor_to_stack(&data.item_in_hand);
        let boat = server.item_registry.boat_item(held.item.id);
        let protect_main_hand = data.action_type.0 == 0
            && matches!(hand, Hand::Left)
            && server
                .item_registry
                .uses_boat_placement(inventory.held_item().item.id);
        if boat.is_none()
            && !protect_main_hand
            && !server.item_registry.uses_boat_placement(descriptor.item.id)
        {
            return None;
        }
        if descriptor.item.id != held.item.id || !data.matches_source_slot(slot, held.uid) {
            return Some(false);
        }

        if data.action_type.0 == 0 {
            return Some(
                BoatBlockClick {
                    player,
                    server: &server,
                    world: &world,
                    data,
                    slot_type,
                    slot,
                    source: held,
                }
                .handle(boat.is_some()),
            );
        }

        let Some(boat) = boat else {
            return Some(false);
        };
        if player.gamemode.load() == GameMode::Spectator {
            return Some(false);
        }
        let event =
            PlayerInteractEvent::new(player, InteractAction::RightClickAir, &Block::AIR, None);
        let event = server.plugin_manager.fire_blocking(&server, event);
        let current = inventory.get_slot(slot);
        if event.cancelled
            || !Arc::ptr_eq(&world, &player.world())
            || player.gamemode.load() == GameMode::Spectator
            || inventory.equipment_slot_index(&slot_type) != Some(slot)
            || current.uid != held.uid
            || !current.are_equal(&held)
        {
            return Some(false);
        }
        let (yaw, pitch) = player.rotation();
        Some(boat.place_from_hand_in_world(&held, player, yaw, pitch, hand, &world))
    }

    const fn interaction_face(face: u8) -> BlockDirection {
        match face {
            0 => BlockDirection::Down,
            2 => BlockDirection::North,
            3 => BlockDirection::South,
            4 => BlockDirection::West,
            5 => BlockDirection::East,
            _ => BlockDirection::Up,
        }
    }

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

    #[allow(clippy::too_many_lines, clippy::collapsible_if, clippy::unreachable)]
    pub fn handle_inventory_action(&self, player: &Arc<Player>, packet: SInventoryTransaction) {
        tracing::debug!("handle_inventory_action: packet={:?}", packet);
        if let TransactionData::UseItem(data) = &packet.transaction_data
            && let Some(accepted) = Self::handle_boat_transaction(player, data)
        {
            // The server owns boat placement and its slot debit. Discard client predictions.
            if !packet.actions.is_empty() || !packet.legacy_set_item_slots.is_empty() {
                player.sync_inventory_to_client();
            }
            self.send_inventory_action_response(
                packet.legacy_request_id,
                u8::from(!accepted),
                Vec::new(),
            );
            return;
        }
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

        for action in &packet.actions {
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
            TransactionData::UseItem(data) => {
                let face = Self::interaction_face(data.block_face);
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
                    return;
                }

                if data.action_type.0 == 0 {
                    // Click block
                    let client_stack = descriptor_to_stack(&data.item_in_hand);

                    let mut held_item = player.inventory().held_item();
                    if !client_stack.is_empty()
                        && (held_item.is_empty() || held_item.item.id != client_stack.item.id)
                    {
                        held_item = client_stack;
                    }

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
                        &EquipmentSlot::MAIN_HAND,
                        &server,
                        &world,
                    );

                    if result.consumes_action() {
                        if !held_item.are_equal(&before_use) {
                            if before_use.is_damageable() && held_item.is_empty() {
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
                            let selected = player.inventory().get_selected_slot() as usize;
                            player.inventory().set_held_item(held_item.clone());
                            player.sync_hand_slot(selected, held_item);
                        }
                        return;
                    }

                    if matches!(result, BlockActionResult::PassToDefaultBlockAction) {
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
                            return;
                        }
                    }

                    let mut stack = held_item;
                    if !stack.is_empty() {
                        let item_id = stack.item.id;
                        let before = stack.clone();
                        player.increment_stat(
                            pumpkin_data::statistic::StatisticCategory::Used,
                            item_id as i32,
                            1,
                        );
                        let item_result = server.item_registry.use_on_block(
                            &mut stack,
                            player,
                            data.block_position,
                            face,
                            data.click_position,
                            block,
                            &server,
                        );

                        if should_try_block_placement(&item_result) {
                            let item_id = stack.item.id;
                            if let Some(placed_block) = pumpkin_data::Block::from_item_id(item_id) {
                                let dummy_use_item_on =
                                    pumpkin_protocol::java::server::play::SUseItemOn {
                                        hand: VarInt(0),
                                        position: data.block_position,
                                        face: VarInt(i32::from(data.block_face)),
                                        cursor_pos: data.click_position,
                                        inside_block: false,
                                        is_against_world_border: false,
                                        sequence: VarInt(0),
                                    };

                                if let Ok(Some(_)) = server.block_registry.place_block(
                                    player,
                                    placed_block,
                                    &server,
                                    &dummy_use_item_on,
                                    data.block_position,
                                    face,
                                ) && player.gamemode.load() != GameMode::Creative
                                {
                                    stack.decrement(1);
                                }
                            }
                        }
                        if before.is_damageable() && stack.is_empty() {
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Broken,
                                item_id as i32,
                                1,
                            );
                            player.world().send_entity_status(
                                player.get_entity(),
                                crate::entity::equipment_break_status(&EquipmentSlot::MAIN_HAND),
                                ActorEventID::None,
                            );
                        }
                        player.inventory().set_held_item(stack);
                    }
                } else if data.action_type.0 == 1 {
                    // Click air / Use item
                    let client_stack = descriptor_to_stack(&data.item_in_hand);

                    let hand = match data.hand {
                        HandSlot::Mainhand => Hand::Right,
                        HandSlot::Offhand => Hand::Left,
                    };
                    let mut held = player.inventory().get_stack_in_hand(hand);
                    if !client_stack.is_empty()
                        && (held.is_empty() || held.item.id != client_stack.item.id)
                    {
                        held = client_stack;
                        player.inventory().set_stack_in_hand(hand, held.clone());
                    }
                    if !held.is_empty() {
                        player.increment_stat(
                            pumpkin_data::statistic::StatisticCategory::Used,
                            held.item.id as i32,
                            1,
                        );
                    }

                    let event = PlayerInteractEvent::new(
                        player,
                        InteractAction::RightClickAir,
                        &pumpkin_data::Block::AIR,
                        None,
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
                if event.cancelled {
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

        self.send_inventory_action_response(packet.legacy_request_id, result, updates);
    }

    fn send_inventory_action_response(
        &self,
        request_id: VarInt,
        result: u8,
        updates: Vec<SlotUpdate>,
    ) {
        if request_id.0 != 0 {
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
                    client_request_id: request_id,
                    containers: container_infos,
                }],
            });
        }
    }
}
