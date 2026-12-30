use super::item_stack_request::SlotUpdate;
#[allow(clippy::wildcard_imports)]
use super::*;
use crate::block::UseWithItemArgs;
use crate::item::{
    items::{
        cart_air_use::use_cart_in_air, firework_rocket::FireworkRocketItem, minecart::MinecartItem,
    },
    registry::should_try_block_placement,
};
use crate::world::World;
use pumpkin_data::Block;
use pumpkin_data::item::Item;
use pumpkin_protocol::bedrock::server::inventory_transaction::HandSlot;
use pumpkin_protocol::bedrock::server::inventory_transaction::UseItemTransactionData;

struct VehicleBlockClick<'a> {
    player: &'a Arc<Player>,
    server: &'a Arc<Server>,
    world: &'a Arc<World>,
    data: &'a UseItemTransactionData,
    block: &'static Block,
    hand: Hand,
    slot_type: EquipmentSlot,
    slot: usize,
    source: ItemStack,
}

impl VehicleBlockClick<'_> {
    fn source_slot_is_current(&self) -> bool {
        let inventory = self.player.inventory();
        let current = inventory.get_slot(self.slot);
        inventory.equipment_slot_index(&self.slot_type) == Some(self.slot)
            && current.uid == self.source.uid
            && current.are_equal(&self.source)
    }

    fn source_is_current(&self) -> bool {
        crate::net::vehicle_block_interaction_is_current(
            self.player,
            self.world,
            &self.data.block_position,
        ) && self.source_slot_is_current()
            && self.world.get_block(&self.data.block_position).id == self.block.id
    }

    fn placement_is_current(&self) -> bool {
        self.source_is_current()
            && crate::net::vehicle_block_use_is_eligible(
                self.player,
                self.world,
                &self.data.block_position,
            )
    }

    fn publish_changed_source(&self, update: ItemStack) {
        if !update.are_equal(&self.source)
            && self
                .player
                .inventory()
                .replace_slot_if_same(self.slot, &self.source, update.clone())
        {
            self.player.sync_hand_slot(self.slot, update);
        }
    }

    fn handle(&self, minecart_click: bool) -> bool {
        let Self {
            player,
            server,
            world,
            data,
            block,
            hand,
            slot_type,
            slot,
            source,
        } = self;
        let event = PlayerInteractEvent::new(
            player,
            InteractAction::RightClickBlock,
            block,
            Some(data.block_position),
            Some(BedrockClient::interaction_face(data.block_face)),
            *hand,
        );
        send_cancellable_blocking! {{
            server;
            event;
            'cancelled: {
                return false;
            }
        }}
        if !self.source_is_current() {
            return false;
        }
        if player.gamemode.load() == GameMode::Spectator {
            let Some(factory) = server.block_registry.get_screen_handler_factory(
                block,
                player,
                &data.block_position,
                server,
                world,
            ) else {
                return false;
            };
            return player
                .open_handled_screen(factory.as_ref(), Some(data.block_position))
                .is_some();
        }

        let mut held = source.clone();
        let face = BedrockClient::interaction_face(data.block_face);
        let hit = BlockHitResult {
            face: &face,
            cursor_pos: &data.click_position,
        };
        if !(minecart_click && player.get_entity().is_sneaking()) {
            let result = server.block_registry.use_with_item_from_slot(
                UseWithItemArgs {
                    server,
                    world,
                    block,
                    position: &data.block_position,
                    player,
                    hit: &hit,
                    item_stack: &mut held,
                    equipment_slot: slot_type,
                },
                Some(*slot),
            );

            if result.consumes_action() {
                self.publish_changed_source(held);
                return true;
            }
            if matches!(result, BlockActionResult::PassToDefaultBlockAction)
                && server
                    .block_registry
                    .on_use(block, player, &data.block_position, &hit, server, world)
                    .consumes_action()
            {
                return true;
            }
        }
        if !self.placement_is_current()
            || player.gamemode.load() == GameMode::Spectator
            || held.is_empty()
        {
            return false;
        }
        if minecart_click {
            return held.are_equal(source)
                && MinecartItem::place_from_slot(
                    source,
                    player,
                    *hand,
                    *slot,
                    world,
                    data.block_position,
                )
                .is_some();
        }
        if let Some(boat) = server.item_registry.boat_item(source.get_item().id) {
            let (yaw, pitch) = player.rotation();
            return held.are_equal(source)
                && boat.place_from_hand_in_world(source, player, yaw, pitch, *hand, world);
        }

        self.use_offhand_item(held, &hit)
    }

    fn use_offhand_item(&self, mut held: ItemStack, hit: &BlockHitResult<'_>) -> bool {
        let Self {
            player,
            server,
            data,
            block,
            world,
            ..
        } = self;
        if server
            .item_registry
            .get_pumpkin_item(held.get_item().id)
            .is_some_and(|item| item.as_any().is::<FireworkRocketItem>())
        {
            return FireworkRocketItem::use_from_slot(
                &self.source,
                self.slot,
                player,
                world,
                data.block_position,
                hit,
                || self.placement_is_current(),
            )
            .consumes_action();
        }

        let face = *hit.face;
        let result = server.item_registry.use_on_block_from_slot(
            &mut held,
            player,
            data.block_position,
            face,
            data.click_position,
            block,
            server,
            Some((self.hand, self.slot)),
        );
        if should_try_block_placement(&result)
            && let Some(placed_block) = pumpkin_data::Block::from_item_id(held.get_item().id)
        {
            let mode = player.gamemode.load();
            let mut remainder = held;
            remainder.decrement_unless_creative(mode, 1);
            let changed = !remainder.are_equal(&self.source);
            let inventory = player.inventory();
            let consumed = matches!(
                server.block_registry.place_block_with_validated_commit(
                    player,
                    placed_block,
                    server,
                    &crate::block::BlockPlaceContext {
                        clicked_pos: data.block_position,
                        clicked_face: face,
                        cursor_pos: data.click_position
                    },
                    &self.source,
                    || self.placement_is_current(),
                    || player.gamemode.load() == mode
                        && self.source_slot_is_current()
                        && (!changed
                            || inventory.replace_slot_if_same(
                                self.slot,
                                &self.source,
                                remainder.clone()
                            )),
                ),
                Ok(Some(_))
            );
            if consumed {
                if changed {
                    player.sync_hand_slot(self.slot, inventory.get_slot(self.slot));
                }
                player.increment_stat(
                    pumpkin_data::statistic::StatisticCategory::Used,
                    i32::from(self.source.get_item().id),
                    1,
                );
            }
            return consumed;
        }
        let consumed = result.consumes_action();
        if consumed {
            self.publish_changed_source(held);
            player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Used,
                i32::from(self.source.get_item().id),
                1,
            );
        }
        consumed
    }
}

impl BedrockClient {
    fn use_vehicle_in_air(
        server: &Arc<Server>,
        world: &Arc<World>,
        player: &Arc<Player>,
        hand: Hand,
        slot: usize,
        expected: &ItemStack,
    ) -> bool {
        if player.gamemode.load() == GameMode::Spectator {
            return false;
        }
        let event = PlayerInteractEvent::new(
            player,
            InteractAction::RightClickAir,
            &Block::AIR,
            None,
            None,
            hand,
        );
        let event = server.plugin_manager.fire_blocking(server, event);
        if event.cancelled
            || !Arc::ptr_eq(world, &player.world())
            || player.gamemode.load() == GameMode::Spectator
            || player
                .inventory()
                .equipment_slot_index(&crate::entity::hand_equipment_slot(hand))
                != Some(slot)
        {
            return false;
        }
        let held = player.inventory().get_slot(slot);
        if held.uid != expected.uid || !held.are_equal(expected) {
            return false;
        }
        if let Some(boat) = server.item_registry.boat_item(held.get_item().id) {
            let (yaw, pitch) = player.rotation();
            return boat.place_from_hand_in_world(&held, player, yaw, pitch, hand, world);
        }
        use_cart_in_air(player, hand, slot, &held, world).consumes_action()
    }

    fn handle_physical_item_transaction(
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
        let minecart = server.item_registry.minecart_item(held.get_item().id);
        let uses_vehicle = |id| {
            server.item_registry.uses_boat_placement(id)
                || server.item_registry.minecart_item(id).is_some()
        };
        let vehicle_click =
            uses_vehicle(held.get_item().id) || uses_vehicle(descriptor.get_item().id);
        let protect_main_hand = data.action_type.0 == 0
            && matches!(hand, Hand::Left)
            && uses_vehicle(inventory.held_item().get_item().id);
        // Reject stale egg clicks before legacy predictions can clear or drop the live slot.
        let egg_click = data.action_type.0 == 0
            && (pumpkin_data::entity::entity_from_egg(held.item.id).is_some()
                || pumpkin_data::entity::entity_from_egg(descriptor.item.id).is_some());
        if (vehicle_click || protect_main_hand || egg_click)
            && (descriptor.get_item().id != held.get_item().id
                || !data.matches_source_slot(slot, held.uid))
        {
            return Some(false);
        }
        if !vehicle_click && !protect_main_hand {
            return None;
        }

        if data.action_type.0 == 1 {
            return Some(Self::use_vehicle_in_air(
                &server, &world, player, hand, slot, &held,
            ));
        }
        if !crate::net::vehicle_block_interaction_is_current(player, &world, &data.block_position) {
            return Some(false);
        }
        let block = world.get_block(&data.block_position);

        Some(
            VehicleBlockClick {
                player,
                server: &server,
                world: &world,
                data,
                block,
                hand,
                slot_type,
                slot,
                source: held,
            }
            .handle(minecart.is_some()),
        )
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

    fn protected_physical_source(player: &Player, packet: &SInventoryTransaction) -> Option<usize> {
        let TransactionData::UseItem(data) = &packet.transaction_data else {
            return None;
        };
        if data.action_type.0 != 0
            || (packet.actions.is_empty() && packet.legacy_set_item_slots.is_empty())
        {
            return None;
        }
        let stack = descriptor_to_stack(&data.item_in_hand);
        // A validated egg always commits through the live slot, even when
        // the client lists a legacy slot without predicting the block use.
        if pumpkin_data::entity::entity_from_egg(stack.item.id).is_none() {
            if data.client_prediction != 1 {
                return None;
            }
            let world = player.world();
            let server = world.server.upgrade()?;
            let block = world.get_block(&data.block_position);
            if (stack.is_empty() || pumpkin_data::Block::from_item_id(stack.item.id).is_none())
                && !server
                    .block_registry
                    .get_pumpkin_block(block.id)
                    .is_some_and(|behaviour| behaviour.requires_physical_item_source())
            {
                return None;
            }
        }
        let (window, slot) = match data.hand {
            HandSlot::Mainhand => (
                WINDOW_ID_INVENTORY,
                u32::try_from(data.hot_bar_slot.0)
                    .ok()
                    .filter(|slot| *slot < 9)?,
            ),
            HandSlot::Offhand => (WINDOW_ID_OFF_HAND, OFF_HAND_BEDROCK_SLOT),
        };
        map_bedrock_slot_to_screen_handler(window, slot)
    }

    #[allow(clippy::too_many_lines, clippy::collapsible_if, clippy::unreachable)]
    pub fn handle_inventory_action(
        &self,
        player: &Arc<Player>,
        packet: SInventoryTransaction,
        regions: &mut crate::world::PacketRegions<'_>,
    ) {
        tracing::debug!("handle_inventory_action: packet={:?}", packet);
        if let TransactionData::UseItem(data) = &packet.transaction_data
            && let Some(accepted) = Self::handle_physical_item_transaction(player, data)
        {
            // The interaction handled or rejected the source. Queued client changes are predictions.
            if !packet.actions.is_empty() || !packet.legacy_set_item_slots.is_empty() {
                player.resync_player_inventory_screen();
            }
            self.send_inventory_action_response(
                player,
                packet.legacy_request_id,
                u8::from(!accepted),
                Vec::new(),
            );
            return;
        }
        let protected_source = Self::protected_physical_source(player, &packet);
        let equipment_before = player.screen_equipment();
        let mut inventory_updated = false;
        let mut updates = Vec::new();
        let mut drops = Vec::new();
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
                        && protected_source != Some(screen_slot)
                    {
                        let current_stack = player_screen_handler
                            .get_slot(screen_slot)
                            .get_cloned_stack();
                        if !current_stack.is_empty() {
                            player_screen_handler
                                .get_slot(screen_slot)
                                .set_stack(ItemStack::EMPTY.clone());
                            player_screen_handler
                                .set_received_stack(screen_slot, ItemStack::EMPTY.clone());
                            drops.push(current_stack);

                            if let Some((_, container, slot)) =
                                bedrock_inventory_slot(screen_slot as i16)
                            {
                                let container_name = if legacy_slot.container_id == 28 {
                                    ContainerName::HotBar
                                } else {
                                    container
                                };
                                record_update(
                                    &mut updates,
                                    FullContainerName {
                                        container_name,
                                        dynamic_id: None,
                                    },
                                    slot as u8,
                                    ItemStack::EMPTY,
                                );
                            }
                            inventory_updated = true;
                        }
                    }
                }
            }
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
                    drops.push(new_stack);
                }
            } else if let Some(window_id) = action.window_id {
                if let Some(screen_slot) =
                    map_bedrock_slot_to_screen_handler(window_id, action.inventory_slot)
                    && protected_source != Some(screen_slot)
                {
                    let item_stack = descriptor_to_stack(&action.new_item);

                    let mut player_screen_handler = player
                        .player_screen_handler
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);

                    player_screen_handler
                        .get_slot(screen_slot)
                        .set_stack(item_stack.clone());
                    player_screen_handler.set_received_stack(screen_slot, item_stack);
                    drop(player_screen_handler);

                    inventory_updated = true;
                }
            }
        }

        let equipment_committed = player.screen_equipment();
        if inventory_updated {
            player.resync_player_inventory_screen();
            player.publish_committed_screen_equipment(&equipment_before, &equipment_committed);
        }
        for stack in drops {
            player.throw_item(stack);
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
                let Some(server) = world.server.upgrade() else {
                    return;
                };

                let mode = player.gamemode.load();
                if mode == GameMode::Spectator {
                    if data.action_type.0 == 0
                        && let Some(factory) = server.block_registry.get_screen_handler_factory(
                            world.get_block(&data.block_position),
                            player,
                            &data.block_position,
                            &server,
                            &world,
                        )
                    {
                        player.open_handled_screen(factory.as_ref(), Some(data.block_position));
                    }
                    return;
                }

                if data.action_type.0 == 0 {
                    // Click block
                    let block = world.get_block(&data.block_position);
                    let client_stack = descriptor_to_stack(&data.item_in_hand);
                    let client_item_id = client_stack.item.id;

                    let inventory = player.inventory();
                    let block_commits_source = server
                        .block_registry
                        .get_pumpkin_block(block.id)
                        .is_some_and(|behaviour| behaviour.requires_physical_item_source());
                    let hand = match data.hand {
                        HandSlot::Mainhand => Hand::Right,
                        HandSlot::Offhand => Hand::Left,
                    };
                    let check_source = hand == Hand::Left
                        || block_commits_source
                        || (!client_stack.is_empty()
                            && pumpkin_data::Block::from_item_id(client_item_id).is_some());
                    let equipment_slot = crate::entity::hand_equipment_slot(hand);
                    let Some(slot) = inventory.equipment_slot_index(&equipment_slot) else {
                        return;
                    };
                    let mut held_item = inventory.get_slot(slot);
                    let spawn_egg =
                        pumpkin_data::entity::entity_from_egg(held_item.item.id).is_some();
                    if check_source
                        || spawn_egg
                        || pumpkin_data::entity::entity_from_egg(client_item_id).is_some()
                    {
                        if client_item_id != held_item.item.id
                            || !data.matches_source_slot(slot, held_item.uid)
                        {
                            player.sync_hand_slot(slot, held_item);
                            return;
                        }
                    } else if !client_stack.is_empty()
                        && (held_item.is_empty() || held_item.item.id != client_item_id)
                    {
                        held_item = client_stack;
                    }
                    let before_use = held_item.clone();
                    let hit = BlockHitResult {
                        face: &face,
                        cursor_pos: &data.click_position,
                    };
                    let result = server.block_registry.use_with_item_from_slot(
                        crate::block::UseWithItemArgs {
                            block,
                            player,
                            position: &data.block_position,
                            hit: &hit,
                            item_stack: &mut held_item,
                            equipment_slot: &equipment_slot,
                            server: &server,
                            world: &world,
                        },
                        block_commits_source.then_some(slot),
                    );

                    if result.consumes_action() {
                        if block_commits_source {
                            return;
                        }
                        if let Some(used) =
                            player.commit_used_hand_stack(slot, &before_use, &held_item)
                        {
                            if before_use.is_damageable()
                                && used.is_empty()
                                && held_item.item == &Item::AIR
                            {
                                player.increment_stat(
                                    pumpkin_data::statistic::StatisticCategory::Broken,
                                    i32::from(before_use.item.id),
                                    1,
                                );
                                player.world().send_entity_status(
                                    player.get_entity(),
                                    crate::entity::equipment_break_status(&equipment_slot),
                                    ActorEventID::None,
                                );
                            }
                            player.sync_hand_slot(slot, player.inventory().get_slot(slot));
                        }
                        return;
                    }

                    if !Arc::ptr_eq(&player.world(), &world) {
                        return;
                    }
                    if matches!(result, BlockActionResult::PassToDefaultBlockAction)
                        && equipment_slot == EquipmentSlot::MAIN_HAND
                    {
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

                    let before = &before_use;
                    // Also checked under the chunk and slot locks. Only read atomic state here.
                    let hand_is_current = || {
                        Arc::ptr_eq(&player.world(), &world)
                            && player.gamemode.load() == mode
                            && inventory.equipment_slot_index(&equipment_slot) == Some(slot)
                    };
                    let source_is_current = || {
                        let current = inventory.get_slot(slot);
                        hand_is_current()
                            && current.uid == before.uid
                            && current.are_equal(before)
                            && (!block_commits_source
                                || world.get_block(&data.block_position).id == block.id)
                    };
                    'fallback: {
                        if before.is_empty() || !source_is_current() {
                            break 'fallback;
                        }
                        let mut stack = before.clone();
                        let item_id = stack.item.id;
                        let record_use = !server.item_registry.uses_boat_placement(item_id)
                            && server.item_registry.should_record_use_on(stack.item, || {
                                world.get_block(&data.block_position)
                            });
                        let deferred = record_use
                            && crate::item::registry::should_defer_use_on_stat(before.item, block);
                        if record_use && !deferred {
                            crate::item::record_item_use(player, stack.item);
                        }
                        if !source_is_current() {
                            return;
                        }
                        let block = world.get_block(&data.block_position);
                        let item_result = server.item_registry.use_on_block_from_slot(
                            &mut stack,
                            player,
                            data.block_position,
                            face,
                            data.click_position,
                            block,
                            &server,
                            Some((hand, slot)),
                        );

                        if should_try_block_placement(&item_result) && source_is_current() {
                            let item_id = stack.item.id;
                            if let Some(placed_block) = pumpkin_data::Block::from_item_id(item_id) {
                                let placed =
                                    server.block_registry.place_block_with_validated_commit(
                                        player,
                                        placed_block,
                                        &server,
                                        &crate::block::BlockPlaceContext {
                                            clicked_pos: data.block_position,
                                            clicked_face: face,
                                            cursor_pos: data.click_position,
                                        },
                                        before,
                                        || true,
                                        || {
                                            inventory.update_slot_if_same(slot, before, |current| {
                                                if !hand_is_current() {
                                                    return false;
                                                }
                                                *current = stack.clone();
                                                current.decrement_unless_creative(mode, 1);
                                                true
                                            })
                                        },
                                    );
                                if deferred && matches!(placed, Ok(Some(_))) {
                                    crate::item::record_item_use(player, before.item);
                                }
                                player.sync_hand_slot(slot, inventory.get_slot(slot));
                                break 'fallback;
                            }
                        }
                        // A spawned mob already committed the egg in the live slot.
                        // Spawner edits still change the local stack and need writeback.
                        if spawn_egg && stack.are_equal(before) && item_result.consumes_action() {
                            if deferred {
                                crate::item::record_item_use(player, before.item);
                            }
                            break 'fallback;
                        }
                        if block_commits_source {
                            if !source_is_current() {
                                return;
                            }
                            if stack.are_equal(before) {
                                break 'fallback;
                            }
                            if !inventory.replace_slot_if_same(slot, before, stack.clone()) {
                                return;
                            }
                        } else if let Some(used) =
                            player.commit_used_hand_stack(slot, before, &stack)
                        {
                            stack = used;
                        } else {
                            break 'fallback;
                        }
                        if deferred && item_result.consumes_action() {
                            crate::item::record_item_use(player, before.item);
                        }
                        if before.is_damageable() && stack.is_empty() {
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Broken,
                                item_id as i32,
                                1,
                            );
                            player.world().send_entity_status(
                                player.get_entity(),
                                crate::entity::equipment_break_status(&equipment_slot),
                                ActorEventID::None,
                            );
                        }
                        if block_commits_source {
                            player.sync_hand_slot(slot, player.inventory().get_slot(slot));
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
                        crate::item::record_air_use(player, held.item);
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
                                    let slot = equippable.slot.clone();
                                    let equipped = held.clone();
                                    let inventory = player.inventory();
                                    let mut equipment_guard = inventory
                                        .entity_equipment
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    let equip_item = equipment_guard
                                        .equipment
                                        .entry(slot.clone())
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
                                    player.enqueue_equipment_change(&slot, &equipped);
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
                let Some(target) = world.get_entity_or_part(target_runtime_id) else {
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

                Self::finish_entity_interaction(
                    player,
                    &server,
                    event.target,
                    event.action,
                    regions,
                );
            }
            TransactionData::ReleaseItem(_data) => {
                if let Some(server) = player.world().server.upgrade() {
                    server.item_registry.release_item(player);
                }
            }
        }

        self.send_inventory_action_response(player, packet.legacy_request_id, result, updates);
    }

    fn send_inventory_action_response(
        &self,
        player: &Arc<Player>,
        request_id: VarInt,
        result: u8,
        updates: Vec<SlotUpdate>,
    ) {
        if request_id.0 != 0 {
            use pumpkin_protocol::bedrock::client::item_stack_response::{
                CItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponseInfo,
                ItemStackResponseSlotInfo,
            };

            use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo;
            let mut container_infos = Vec::new();
            let mut affected = super::item_stack_request::AcknowledgedSlots::new();
            if result == 0 {
                for update in updates {
                    affected.push((
                        ItemStackRequestSlotInfo {
                            container_name: update.container_name.clone(),
                            slot_id: update.slot_id,
                            stack_id: update.stack_id.0,
                        },
                        ItemStack::EMPTY.clone(),
                    ));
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

            let response = CItemStackResponse {
                responses: vec![ItemStackResponseInfo {
                    result,
                    client_request_id: request_id,
                    containers: container_infos,
                }],
            };
            let personal: pumpkin_inventory::screen_handler::SharedScreenHandler =
                player.player_screen_handler.clone();
            if matches!(
                self.enqueue_stack_request_response(
                    player,
                    &personal,
                    &[affected],
                    &response,
                    None
                ),
                super::item_stack_request::StackResponseDelivery::ResyncNow
            ) {
                player.resync_player_inventory_screen();
            }
        }
    }

    pub(crate) fn finish_entity_interaction(
        player: &Arc<Player>,
        server: &Arc<Server>,
        target: Arc<dyn EntityBase>,
        action: ActionType,
        regions: &mut crate::world::PacketRegions<'_>,
    ) {
        if target.get_entity().is_removed() {
            return;
        }
        let Some(target) = regions.interaction_target(target, action) else {
            return;
        };
        if !player.can_interact_with_entity(target.as_ref(), 1.0) {
            return;
        }
        match action {
            ActionType::Interact | ActionType::InteractAt => {
                let mut stack = player.inventory().held_item();
                let item_id = stack.item.id;
                let before = stack.clone();
                let native_interaction =
                    target.interact_with_hand(player, &mut stack, pumpkin_util::Hand::Right);
                if !native_interaction.unwrap_or_else(|| target.interact(player, &mut stack)) {
                    server
                        .item_registry
                        .use_on_entity(&mut stack, player, &target);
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
                            crate::entity::equipment_break_status(&EquipmentSlot::MAIN_HAND),
                            ActorEventID::None,
                        );
                    }
                }
                // TODO: interaction and statistic listeners may change the hand, this write-back overwrites it
                player.inventory().set_held_item(stack);
            }
            ActionType::Attack => player.attack(&target),
        }
    }
}
