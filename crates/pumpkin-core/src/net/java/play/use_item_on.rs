#[allow(clippy::wildcard_imports)]
use super::*;
use crate::block::{
    BlockPlaceContext, UseWithItemArgs,
    entities::BlockEntity,
    placement::{PlacementCommit, PlacementSource, PlacementStates},
};
use crate::item::registry::{should_defer_use_on_stat, should_try_block_placement};
use pumpkin_data::block_properties::BlockProperties;
use pumpkin_inventory::{Inventory, screen_handler::OFF_HAND_SCREEN_SLOT};
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{CSetContainerSlot, CSetPlayerInventory},
};
use pumpkin_util::version::JavaMinecraftVersion;

#[cfg(test)]
thread_local! {
    pub(crate) static BEFORE_BLOCK_USE: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

const HOTBAR_SCREEN_START: usize = 36;

impl JavaClient {
    #[allow(clippy::too_many_lines)]
    pub fn handle_use_item_on(
        &self,
        player: &Arc<Player>,
        use_item_on: &SUseItemOn,
        server: &Arc<Server>,
    ) -> Result<(), BlockPlacingError> {
        if !player.has_client_loaded() {
            return Ok(());
        }
        player.update_last_action_time();
        self.update_sequence(use_item_on.sequence.0);

        let position = use_item_on.position;
        let cursor_pos = use_item_on.cursor_pos;

        let mut placement = None;

        let hand = Hand::from_packet_id(use_item_on.hand.0);
        if !player.can_interact_with_block_at(&position, 1.0) {
            // Correct the predicted item without looking up an out-of-reach block.
            if let Ok(hand) = hand {
                let source = PlacementSource::capture(player, hand);
                if source.is_placement_item() {
                    resend_hand_slot(player, source.slot);
                }
            }
            return Err(BlockPlacingError::BlockOutOfReach);
        }

        let Ok(face) = BlockDirection::try_from(use_item_on.face.0) else {
            return Err(BlockPlacingError::InvalidBlockFace);
        };

        let Ok(hand) = hand else {
            return Err(BlockPlacingError::InvalidHand);
        };

        let source = PlacementSource::capture(player, hand);
        let placement_item = source.is_placement_item();
        let world = player.world();
        if world.is_in_spawn_protection(player, &position) {
            player.send_system_message(&TextComponent::translate_cross(
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                [TextComponent::text(player.gameprofile.name.clone())],
            ));
            resend_use_item_on(player, &world, position, face, source.slot, None);
            return Ok(());
        }

        let was_spectator = player.gamemode.load() == GameMode::Spectator;
        let (block, clicked_state) = world.get_block_and_state_id(&position);
        let states = PlacementStates::capture(
            &world,
            position,
            face,
            clicked_state,
            Block::from_item_id(source.stack.item.id),
        );
        let default_pot = server.block_registry.uses_default_pot();
        let using_pot = default_pot && block == &Block::DECORATED_POT;
        let original_pot = if !was_spectator && using_pot {
            world.get_block_entity(&position)
        } else {
            None
        };

        let event = PlayerInteractEvent::new(
            player,
            InteractAction::RightClickBlock,
            block,
            Some(position),
            Some(face),
            hand,
        );

        send_cancellable_blocking! {{
            server;
            event;
            'cancelled: {
                resend_use_item_on(player, &world, position, face, source.slot, Some(states));
                return Ok(());
            }
        }}

        // A callback must not redirect a transfer to a replacement stack or a new container.
        let using_composter =
            block == &Block::COMPOSTER && server.block_registry.uses_default_composter();
        let guard_source = placement_item || using_pot || block == &Block::COMPOSTER;
        let can_continue = || {
            if was_spectator
                || player.gamemode.load() == GameMode::Spectator
                || !Arc::ptr_eq(&player.world(), &world)
            {
                return false;
            }
            let (current, current_state) = world.get_block_and_state_id(&position);
            if (placement_item || using_composter) && current_state != clicked_state {
                return false;
            }
            if default_pot && current == &Block::DECORATED_POT {
                return original_pot.as_ref().is_some_and(|pot| {
                    world
                        .get_live_block_entity(&position)
                        .is_some_and(|live| Arc::ptr_eq(&live, pot))
                }) && source.is_current(player);
            }
            !guard_source || (current == block && source.is_current(player))
        };
        let reject_use = || {
            if placement_item {
                resend_use_item_on(player, &world, position, face, source.slot, Some(states));
            } else if using_pot || block == &Block::COMPOSTER {
                states.refresh_cells(&world, position, face);
                source.sync(player);
            }
        };
        if player.gamemode.load() == GameMode::Spectator {
            // A Survival placement may already have been predicted before the mode changed.
            if Arc::ptr_eq(&player.world(), &world)
                && let Some(factory) = server.block_registry.get_screen_handler_factory(
                    world.get_block(&position),
                    player,
                    &position,
                    server,
                    &world,
                )
            {
                player.open_handled_screen(factory.as_ref(), Some(position));
            }
            reject_use();
            return Ok(());
        }
        if !can_continue() {
            reject_use();
            return Ok(());
        }

        let inventory = player.inventory();
        let item = inventory.get_stack_in_hand(hand);
        if !placement_item && !item.is_empty() && Block::from_item_id(item.item.id).is_some() {
            resend_use_item_on(player, &world, position, face, source.slot, Some(states));
            return Ok(());
        }
        let record_use = !item.is_empty()
            && server
                .item_registry
                .should_record_use_on(item.item, || world.get_block(&position));
        let defer_item_stat =
            record_use && (placement_item || should_defer_use_on_stat(world.get_block(&position)));
        // TODO: move the remaining blocks to their own use statistics before deferring all items.
        if record_use && !defer_item_stat {
            crate::item::record_item_use(player, item.item);
        }
        if !can_continue() {
            reject_use();
            return Ok(());
        }
        // Dispatch against the validated target, even if a writer replaces it now.
        let (block, dispatch_state) = if guard_source {
            (block, clicked_state)
        } else {
            world.get_block_and_state_id(&position)
        };
        if (default_pot && block == &Block::DECORATED_POT && original_pot.is_none())
            || (block == &Block::COMPOSTER
                && !using_composter
                && server.block_registry.uses_default_composter())
        {
            return Ok(());
        }
        // A non-placement interaction can pick up a new hand after the event or statistic.
        // Pin that effective hand for the entire block and item callback chain.
        let refreshed;
        let source = if guard_source {
            &source
        } else {
            refreshed = PlacementSource::capture(player, hand);
            if refreshed.is_placement_item() {
                resend_use_item_on(player, &world, position, face, refreshed.slot, Some(states));
                return Ok(());
            }
            &refreshed
        };
        let can_dispatch = || {
            can_continue()
                && (guard_source
                    || (source.is_current(player)
                        && world.get_block_state_id_if_loaded(&position) == Some(dispatch_state)))
        };
        let before = source.stack.clone();
        let mut item = before.clone();
        let held_item_empty = inventory.held_item().is_empty();
        let off_hand_item_empty = inventory.off_hand_item().is_empty();

        let equipment_slot = if matches!(hand, Hand::Right) {
            EquipmentSlot::MAIN_HAND
        } else {
            EquipmentSlot::OFF_HAND
        };

        let slot_index = source.slot;
        let sneaking = player.get_entity().is_sneaking();

        // Code based on the java class ServerPlayerInteractionManager
        if !(sneaking && (!held_item_empty || !off_hand_item_empty)) {
            #[cfg(test)]
            if let Some(before_use) = BEFORE_BLOCK_USE.take() {
                before_use();
            }
            let Some((result, used_default)) = Self::call_use_item_on(
                player,
                &position,
                &cursor_pos,
                face,
                &mut item,
                &equipment_slot,
                &world,
                block,
                server,
                source,
                dispatch_state,
                original_pot.as_ref(),
                can_dispatch,
            ) else {
                reject_use();
                return Ok(());
            };
            if result.consumes_action() {
                // The built-in composter dispatches extraction inline so a rejected spawn
                // cannot fall through to placement. It is still a default block action.
                let extracted = using_composter
                    && pumpkin_data::block_properties::ComposterLikeProperties::from_state_id(
                        dispatch_state,
                    )
                    .level
                        == 8;
                let mut before_advancement = None;
                if !used_default && !extracted && Arc::ptr_eq(&player.world(), &world) {
                    let (block, state) = world.get_block_and_state_id(&position);
                    before_advancement = Some(state);
                    trigger_item_used_on_block_advancement(
                        player, &world, &position, block, &before,
                    );
                }
                // A listener can flush the transfer update before silently replacing the block.
                if using_pot || using_composter {
                    world.refresh_pending_block_update(position, before_advancement, states.epoch);
                }
                // Pots and composters commit transfers before notifying statistic listeners.
                let already_committed =
                    (using_pot || block == &Block::COMPOSTER) && item.are_equal(&before);
                if already_committed || (used_default && !source.can_reconcile_pass(player, &item))
                {
                    source.sync(player);
                } else {
                    sync_used_hand_item(player, hand, slot_index, &before, &item);
                }

                if matches!(result, BlockActionResult::SuccessServer) {
                    player.swing_hand(hand, true);
                }
                return Ok(());
            }
            if !can_dispatch() {
                if !item.are_equal(&before) && source.can_reconcile_pass(player, &item) {
                    sync_used_hand_item(player, hand, slot_index, &before, &item);
                }
                reject_use();
                return Ok(());
            }
        }

        if item.is_empty() {
            if placement_item {
                reject_use();
            } else if !before.is_empty() && source.can_reconcile_pass(player, &item) {
                sync_used_hand_item(player, hand, slot_index, &before, &item);
            }
            return Ok(());
        }

        let (block, item_target) = world.get_block_and_state_id(&position);
        if placement_item && item_target != clicked_state {
            reject_use();
            return Ok(());
        }
        let used_item = item.item;
        let item_result = server.item_registry.use_on_block_with_hand(
            &mut item, player, position, face, cursor_pos, block, server, hand,
        );

        // use_on_block may have moved the player, skip placement and old-world reads
        let still_in_world = Arc::ptr_eq(&player.world(), &world);

        if should_try_block_placement(&item_result)
            && let Some(placed_block) = Block::from_item_id(item.item.id)
        {
            if !still_in_world
                || !source.is_current(player)
                || !source.matches_stack(&item)
                || world.get_block_state_id_if_loaded(&position) != Some(item_target)
            {
                reject_use();
                return Ok(());
            }
            let place_context = BlockPlaceContext {
                clicked_pos: position,
                clicked_face: face,
                cursor_pos,
            };
            let result = Self::run_is_block_place(
                player,
                placed_block,
                server,
                &place_context,
                source,
                states,
            );
            if result.is_err() {
                reject_use();
            }
            placement = result?;
        }

        let placed = placement.is_some();
        if !placed && !item_result.consumes_action() {
            if !item.are_equal(&before) && source.can_reconcile_pass(player, &item) {
                sync_used_hand_item(player, hand, slot_index, &before, &item);
            }
            // Prediction used the original hand even if a callback returned a non-block.
            if placement_item {
                reject_use();
            } else {
                states.refresh_cells(&world, position, face);
            }
            return Ok(());
        }

        if defer_item_stat
            && (placed
                || matches!(
                    item_result,
                    BlockActionResult::Success | BlockActionResult::SuccessServer
                ))
        {
            crate::item::record_item_use(player, used_item);
        }

        // placement events may also have moved the player
        if Arc::ptr_eq(&player.world(), &world) {
            // fresh block: advancement reads the result
            let block = world.get_block(&position);
            trigger_item_used_on_block_advancement(player, &world, &position, block, &before);
        }

        if let Some(commit) = placement {
            source.sync(player);
            states.refresh_after_placement(&world, position, face, commit);
            for candidate in [position, position.offset(face.to_offset())] {
                resend_placement_state(player, &world, position, candidate);
            }
        }

        if matches!(item_result, BlockActionResult::SuccessServer) {
            player.swing_hand(hand, true);
        }

        sync_used_hand_item(player, hand, slot_index, &before, &item);

        Ok(())
    }

    #[expect(clippy::too_many_arguments)]
    fn call_use_item_on(
        player: &Arc<Player>,
        position: &BlockPos,
        cursor_pos: &Vector3<f32>,
        face: BlockDirection,
        held_item: &mut ItemStack,
        equipment_slot: &EquipmentSlot,
        world: &Arc<World>,
        block: &Block,
        server: &Arc<Server>,
        source: &PlacementSource,
        dispatch_state: pumpkin_data::BlockStateId,
        original_pot: Option<&Arc<dyn BlockEntity>>,
        can_continue: impl FnOnce() -> bool,
    ) -> Option<(BlockActionResult, bool)> {
        let result = server.block_registry.use_with_item_at(
            UseWithItemArgs {
                server,
                world,
                block,
                position,
                player,
                hit: &BlockHitResult {
                    face: &face,
                    cursor_pos,
                },
                item_stack: held_item,
                equipment_slot,
            },
            source,
            dispatch_state,
            original_pot,
        )?;

        if result.consumes_action() {
            return Some((result, false));
        }

        if matches!(result, BlockActionResult::PassToDefaultBlockAction)
            && equipment_slot == &EquipmentSlot::MAIN_HAND
        {
            if !can_continue() {
                // Let the caller reconcile inventory-only edits from the block callback.
                return Some((BlockActionResult::Pass, false));
            }
            let result = server.block_registry.on_use(
                block,
                player,
                position,
                &BlockHitResult {
                    face: &face,
                    cursor_pos,
                },
                server,
                world,
            );

            if result.consumes_action() {
                return Some((result, true));
            }
        }

        Some((BlockActionResult::Pass, false))
    }

    fn run_is_block_place(
        player: &Arc<Player>,
        block: &'static Block,
        server: &Arc<Server>,
        place_context: &BlockPlaceContext,
        source: &PlacementSource,
        states: PlacementStates,
    ) -> Result<Option<PlacementCommit>, BlockPlacingError> {
        match server.block_registry.place_block_from(
            player,
            block,
            server,
            place_context,
            &source.stack,
            Some((source, states)),
        ) {
            Ok(placement) => Ok(placement),
            Err(crate::block::registry::BlockPlacingError::InvalidGamemode) => {
                Err(BlockPlacingError::InvalidGamemode)
            }
            Err(crate::block::registry::BlockPlacingError::BlockOutOfWorld) => {
                Err(BlockPlacingError::BlockOutOfWorld)
            }
        }
    }
}

/// Resends the clicked block and the one next to it, like the end of `handleUseItemOn`,
/// and the used hand's slot.
fn resend_use_item_on(
    player: &Player,
    world: &Arc<World>,
    position: BlockPos,
    face: BlockDirection,
    slot_index: usize,
    states: Option<PlacementStates>,
) {
    if let Some(states) = states {
        states.refresh_cells(world, position, face);
    }
    for cell in [position, position.offset(face.to_offset())] {
        resend_placement_state(player, world, position, cell);
    }
    resend_hand_slot(player, slot_index);
}

// Use-on predicts block states. Only a predicted break needs block entity data after ACK.
fn resend_placement_state(player: &Player, world: &Arc<World>, clicked: BlockPos, cell: BlockPos) {
    if Arc::ptr_eq(&player.world(), world)
        && player.can_interact_with_block_at(&clicked, 1.0)
        && player.has_received_chunk_at(cell)
        && let Some(state) = world.get_block_state_id_if_loaded(&cell)
    {
        player.try_send_client_packet(&CBlockUpdate::new(cell, VarInt(i32::from(state.as_u16()))));
    }
}

/// The client already took the item it predicted placing out of the used hand.
fn resend_hand_slot(player: &Player, slot_index: usize) {
    // Older clients may ignore set_player_inventory for the selected hotbar slot.
    if player
        .client
        .java()
        .is_some_and(|client| client.version.load() < JavaMinecraftVersion::V_26_1)
    {
        repair_legacy_placement_slot(player, slot_index);
        return;
    }
    let inventory = player.inventory();
    player.try_send_slot_set_packet(&CSetPlayerInventory::new(
        (slot_index as i32).into(),
        &ItemStackSerializer::from(inventory.get_stack(slot_index)),
    ));
}

fn trigger_item_used_on_block_advancement(
    player: &Player,
    world: &World,
    position: &BlockPos,
    block: &Block,
    used_item: &ItemStack,
) {
    let state = pumpkin_data::block_properties::CopperBulbLikeProperties::handles_block_id(
        block.id,
    )
    .then(|| {
        let props = pumpkin_data::block_properties::CopperBulbLikeProperties::from_state_id(
            world.get_block_state(position).id,
        );
        ("lit".to_string(), props.r#lit.to_string())
    });
    let is_smokey = crate::block::blocks::campfire::CampfireBlock::is_smokey_pos(world, position);
    let biome = Some(world.get_biome(position).registry_id.to_string());

    player.trigger_advancement(
        crate::entity::player::advancement::trigger::AdvancementTrigger::ItemUsedOnBlock {
            block_id: format!("minecraft:{}", block.name),
            item_id: used_item.item.registry_key.to_string(),
            state,
            smokey: Some(is_smokey),
            biome,
        },
    );
}

fn sync_used_hand_item(
    player: &Player,
    hand: Hand,
    slot_index: usize,
    before: &ItemStack,
    after: &ItemStack,
) {
    let inventory = player.inventory();
    let Some(stack) = Player::used_hand_stack(&inventory.get_stack(slot_index), before, after)
    else {
        return;
    };

    // Broadcast the break entity status before the slot sync; the client
    // needs the old item texture in the slot for break particles.
    // A transferred tool keeps its item ID at count zero. Durability breakage clears it.
    if before.is_damageable() && stack.is_empty() && after.item == &Item::AIR {
        let slot = if matches!(hand, Hand::Right) {
            &EquipmentSlot::MAIN_HAND
        } else {
            &EquipmentSlot::OFF_HAND
        };
        player.increment_stat(StatisticCategory::Broken, i32::from(before.item.id), 1);
        player.world().send_entity_status(
            player.get_entity(),
            equipment_break_status(slot),
            ActorEventID::None,
        );
    }

    // The Broken statistic event may have changed the slot.
    if player.commit_used_hand_stack(slot_index, before, after) {
        player.sync_hand_slot(slot_index, inventory.get_slot(slot_index));
    }
}

fn repair_legacy_placement_slot(player: &Player, slot_index: usize) {
    let screen_slot = if slot_index == PlayerInventory::OFF_HAND_SLOT {
        OFF_HAND_SCREEN_SLOT as i16
    } else {
        (HOTBAR_SCREEN_START + slot_index) as i16
    };
    let (screen_id, revision) = {
        let screen = player
            .player_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            screen.sync_id() as i8,
            screen.get_behaviour().next_revision() as i32,
        )
    };
    // The client may have spent an item locally even when the server slot did not change.
    let stack = ItemStackSerializer::from(player.inventory().get_slot(slot_index));
    player.try_send_client_packet(&CSetContainerSlot::new(
        screen_id,
        revision,
        screen_slot,
        &stack,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use crate::plugin::block::block_place::BlockPlaceEvent;
    use crate::plugin::{BoxFuture, EventRwHandler, api::events::EventPriority};
    use crate::test_support::TestServer;
    use pumpkin_data::{
        item::Item,
        item_stack::ItemStack,
        packet::CURRENT_MC_VERSION,
        packet::clientbound::play::{BLOCK_UPDATE, SET_PLAYER_INVENTORY},
    };
    use pumpkin_protocol::{
        codec::var_int::VarInt, java::client::play::CKeepAlive,
        java::packet_decoder::TCPNetworkDecoder, ser::NetworkReadExt,
    };
    use pumpkin_util::permission::PermissionLvl;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct CancelInteract(AtomicBool);
    impl EventRwHandler<PlayerInteractEvent> for CancelInteract {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move { event.cancelled = self.0.load(Ordering::Relaxed) })
        }
    }

    struct CancelPlace(AtomicBool, AtomicUsize);
    impl EventRwHandler<BlockPlaceEvent> for CancelPlace {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.1.fetch_add(1, Ordering::Relaxed);
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }

    struct SwitchWorld(AtomicBool, Arc<World>);
    impl EventRwHandler<BlockPlaceEvent> for SwitchWorld {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.load(Ordering::Relaxed) {
                    event.cancelled = true;
                    event
                        .player
                        .living_entity
                        .entity
                        .world
                        .store(self.1.clone());
                }
            })
        }
    }

    fn start_offhand_brushing(
        server: &Arc<Server>,
        player: &Arc<Player>,
        pos: BlockPos,
    ) -> Result<ItemStack, Box<dyn std::error::Error>> {
        use pumpkin_nbt::compound::NbtCompound;

        let world = player.world();
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.set_block_state(
            &pos,
            Block::SUSPICIOUS_SAND.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let mut tag = NbtCompound::new();
        tag.put_string("LootTable", "minecraft:archaeology/desert_pyramid".into());
        tag.put_int("LootTableSeed", 1);
        assert_eq!(world.load_block_entity_nbt(pos, &tag), Some(true));
        player.set_client_loaded(true);
        player.permission_lvl.store(PermissionLvl::Four);
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_player(player);
        player.teleport(Vector3::new(8.5, 64.0, 11.5), None, None, player.world());
        player.get_entity().set_rotation(180.0, 0.0);
        let brush = ItemStack::new(1, &Item::BRUSH);
        player
            .inventory
            .set_stack_in_hand(Hand::Left, brush.clone());
        let packet = SUseItemOn {
            hand: VarInt(1),
            position: pos,
            face: VarInt(BlockDirection::South.to_index().into()),
            cursor_pos: Vector3::new(0.5, 0.5, 1.0),
            inside_block: false,
            is_against_world_border: false,
            sequence: VarInt(1),
        };
        player
            .client
            .java()
            .ok_or("missing client")?
            .handle_use_item_on(player, &packet, server)?;
        assert_eq!(
            player.living_entity.item_use_time.load(Ordering::Relaxed),
            200
        );
        Ok(brush)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spectator_switch_stops_brushing() -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Spectator")?;
        let pos = BlockPos::new(8, 65, 8);
        start_offhand_brushing(&server, &player, pos)?;
        assert!(player.set_gamemode(GameMode::Spectator));
        assert_eq!(
            player.living_entity.item_use_time.load(Ordering::Relaxed),
            0
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn brush_offhand_excavates_seeded_loot_on_tenth_stroke()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::SuspiciousSandLikeProperties;
        use pumpkin_nbt::compound::NbtCompound;

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Excavator")?;
        let pos = BlockPos::new(8, 65, 8);
        let brush = start_offhand_brushing(&server, &player, pos)?;
        let tick = |time| {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .load_from(0, i64::from(time));
            server
                .item_registry
                .on_use_tick(&brush, player.as_ref(), 201 - time);
        };
        let stage =
            || SuspiciousSandLikeProperties::from_state_id(world.get_block_state_id(&pos)).dusted;
        tick(4);
        assert_eq!(stage(), 0);
        for (time, expected) in [
            (5, 1),
            (15, 1),
            (25, 2),
            (35, 2),
            (45, 2),
            (55, 3),
            (65, 3),
            (75, 3),
            (85, 3),
        ] {
            tick(time);
            assert_eq!(stage(), expected, "tick {time}");
        }
        assert!(
            player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .progress
                .map
                .get(pumpkin_data::advancement::Advancement::ADVENTURE_SALVAGE_SHERD)
                .is_some_and(|progress| progress
                    .get_completed_criteria()
                    .any(|key| &*key == "desert_pyramid"))
        );
        let entity = world.get_block_entity(&pos).ok_or("missing brushable")?;
        let update = entity.chunk_data_nbt().ok_or("missing update")?;
        assert_eq!(update.get_byte("hit_direction"), Some(3));
        assert_eq!(
            update
                .get_compound("item")
                .and_then(|item| item.get_string("id")),
            Some("minecraft:tnt")
        );
        let mut save = NbtCompound::new();
        entity.write_nbt(&mut save);
        assert!(save.get("LootTable").is_none());
        assert!(save.get_compound("item").is_some());
        assert_eq!(
            player.inventory.get_stack_in_hand(Hand::Left).get_damage(),
            0
        );
        tick(95);
        assert_eq!(world.get_block(&pos).id, Block::SAND.id);
        assert_eq!(
            player.inventory.get_stack_in_hand(Hand::Left).get_damage(),
            1
        );
        let drops = world.get_nearby_entities(pos.to_centered_f64(), 2.0);
        assert_eq!(drops.len(), 1);
        let drop = drops.values().next().ok_or("missing drop")?;
        assert_eq!(drop.get_entity().pos.load(), Vector3::new(8.5, 65.625, 9.5));
        assert_eq!(drop.get_entity().velocity.load(), Vector3::default());
        player.get_entity().set_rotation(0.0, 0.0);
        tick(96);
        assert_eq!(
            player.living_entity.item_use_time.load(Ordering::Relaxed),
            0
        );
        Ok(())
    }

    fn use_on_top(position: BlockPos) -> SUseItemOn {
        SUseItemOn {
            hand: VarInt(0),
            position,
            face: VarInt(BlockDirection::Up.to_index().into()),
            cursor_pos: Vector3::new(0.5, 1.0, 0.5),
            inside_block: false,
            is_against_world_border: false,
            sequence: VarInt(1),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sign_formatting_and_applicator_statistics() -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::sign::SignEntityRef;
        use pumpkin_data::{
            packet::clientbound::play::OPEN_SIGN_EDITOR, statistic::StatisticCategory,
        };
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "SignWriter")?;
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        player.set_client_loaded(true);
        player.permission_lvl.store(PermissionLvl::Four);
        player.teleport(Vector3::new(8.5, 64.0, 10.5), None, None, player.world());
        player.get_entity().set_rotation(180.0, 35.0);
        let client = player.client.java().ok_or("missing Java client")?;
        player
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::OAK_SIGN));
        client.handle_use_item_on(&player, &use_on_top(pos.down()), &server)?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        assert!(client.try_send_packet(&CKeepAlive::new(1)));
        let packets =
            test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 1)
                .await?;
        let open = packets
            .iter()
            .position(|p| p.id == OPEN_SIGN_EDITOR.0)
            .ok_or("missing sign editor")?;
        assert!(packets[..open].iter().any(|p| p.id == BLOCK_UPDATE.0
            && p.payload.as_ref().get_block_pos(&CURRENT_MC_VERSION).ok() == Some(pos)));
        client.handle_sign_update(
            &player,
            &SUpdateSign {
                location: pos,
                is_front_text: true,
                line_1: "§Aaa§o§rΩ§x§§4終§",
                line_2: "",
                line_3: "",
                line_4: "",
            },
        );
        let live = world.get_block_entity(&pos).ok_or("missing sign")?;
        let sign = SignEntityRef::from_block_entity(&*live).ok_or("wrong sign type")?;
        assert_eq!(
            serde_json::from_str::<pumpkin_util::text::TextComponent>(
                &sign.front_text().get_message(0, false)
            )?
            .get_text(),
            "aaΩ§x§終§"
        );
        player
            .inventory()
            .set_stack(0, ItemStack::new(2, &Item::RED_DYE));
        for _ in 0..2 {
            client.handle_use_item_on(&player, &use_on_top(pos), &server)?;
            assert_eq!(
                player.get_stat(StatisticCategory::Used, i32::from(Item::RED_DYE.id)),
                1
            );
            assert_eq!(player.inventory().get_stack(0).item_count, 1);
        }
        Ok(())
    }

    fn place_vault(player: &Arc<Player>, ominous: bool) -> BlockPos {
        use pumpkin_data::block_properties::VaultLikeProperties;
        let world = player.world();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let mut props = VaultLikeProperties::default(&Block::VAULT);
        props.ominous = ominous;
        world.set_block_state(
            &pos,
            props.to_state_id(&Block::VAULT),
            BlockFlags::NOTIFY_ALL,
        );
        player.set_client_loaded(true);
        player.permission_lvl.store(PermissionLvl::Four);
        player.teleport(Vector3::new(8.5, 64.0, 10.5), None, None, player.world());
        pos
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vault_preview_does_not_replace_the_reward_table()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::{VaultLikeProperties, VaultState};
        use pumpkin_nbt::NbtCompound;
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "VaultPreview")?;
        let pos = place_vault(&player, true);
        let client = player.client.java().ok_or("missing Java client")?;
        let mut packet = use_on_top(pos);
        packet.hand = VarInt(1);
        let key = ItemStack::new(1, &Item::OMINOUS_TRIAL_KEY);
        player.inventory.set_stack_in_hand(Hand::Left, key.clone());
        let mut config = NbtCompound::new();
        config.put_compound("key_item", key.to_nbt().ok_or("missing key")?);
        config.put_string(
            "override_loot_table_to_display",
            "minecraft:blocks/poppy".into(),
        );
        let mut nbt = NbtCompound::new();
        for (table, mode, expected) in [
            (
                "minecraft:blocks/vault",
                pumpkin_util::GameMode::Survival,
                VaultState::Active,
            ),
            (
                "minecraft:chests/trial_chambers/reward_ominous",
                pumpkin_util::GameMode::Creative,
                VaultState::Unlocking,
            ),
        ] {
            player.gamemode.store(mode);
            config.put_string("loot_table", table.into());
            nbt.put_compound("config", config.clone());
            world.load_block_entity_nbt(pos, &nbt).ok_or("load vault")?;
            let vault = world.get_block_entity(&pos).ok_or("vault")?;
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = 20;
            vault.tick(&world);
            let update = vault.chunk_data_nbt().ok_or("missing update")?;
            assert_eq!(
                update
                    .get_compound("shared_data")
                    .and_then(|data| data.get_compound("display_item"))
                    .and_then(|item| item.get_string("id")),
                Some("minecraft:poppy")
            );
            client.handle_use_item_on(&player, &packet, &server)?;
            assert_eq!(
                VaultLikeProperties::from_state_id(world.get_block_state_id(&pos)).vault_state,
                expected
            );
            assert!(player.inventory.off_hand_item().are_equal(&key));
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vault_fail_sound_cooldown_and_successful_key_statistics()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{packet::clientbound::play::SOUND, sound::Sound};
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "VaultUser")?;
        let (other, _peer) = test_support::java_sound_recipient(&server, &world, "NextUser")?;
        let pos = place_vault(&player, false);
        other.get_entity().set_pos(Vector3::new(10.5, 64.0, 8.5));
        let client = player.client.java().ok_or("missing Java client")?;
        let vault = world.get_block_entity(&pos).ok_or("missing vault")?;
        let age = |time| {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time;
        };
        age(20);
        vault.tick(&world);
        let use_item = || client.handle_use_item_on(&player, &use_on_top(pos), &server);
        player
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::EMERALD));
        for time in [20, 34, 35] {
            age(time);
            use_item()?;
        }
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::EMERALD.id)),
            0
        );
        player
            .inventory()
            .set_stack(0, ItemStack::new(2, &Item::TRIAL_KEY));
        use_item()?;
        assert_eq!(player.inventory().held_item().item_count, 1);
        let saved = world.get_block_entity_nbt(&pos).ok_or("vault save")?;
        let count = saved
            .get_compound("server_data")
            .and_then(|data| data.get_list("items_to_eject"))
            .ok_or("no rewards")?
            .len();
        for i in 0..=count + 1 {
            age(49 + 20 * i as i64);
            vault.tick(&world);
        }
        let saved = world.get_block_entity_nbt(&pos).ok_or("completed vault")?;
        world.load_block_entity_nbt(pos, &saved).ok_or("reload")?;
        use_item()?;
        assert_eq!(player.inventory().held_item().item_count, 1);
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::TRIAL_KEY.id)),
            1
        );

        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        assert!(client.try_send_packet(&CKeepAlive::new(42)));
        let packets =
            test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 42)
                .await?;
        let mut sounds = Vec::new();
        for packet in packets.iter().filter(|packet| packet.id == SOUND.0) {
            let mut payload = packet.payload.as_ref();
            let id = payload.get_var_int()?.0 - 1;
            payload.get_var_int()?;
            sounds.push((id, (&payload[16..]).get_f32_be()?));
        }
        let fail = (Sound::BlockVaultInsertItemFail as i32, 1.0);
        assert_eq!(sounds.len(), count + 6);
        assert_eq!(&sounds[..2], &[fail, fail]);
        assert_eq!(sounds[2], (Sound::BlockVaultInsertItem as i32, 1.0));
        assert_eq!(sounds[3], (Sound::BlockVaultOpenShutter as i32, 1.0));
        let ejections = &sounds[4..4 + count];
        assert!(
            ejections
                .iter()
                .all(|(id, _)| *id == Sound::BlockVaultEjectItem as i32)
        );
        assert_eq!(ejections.first().map(|s| s.1), Some(0.8));
        assert!(ejections.windows(2).all(|pair| pair[0].1 < pair[1].1));
        assert_eq!(ejections.last().map(|s| s.1), Some(1.2));
        assert_eq!(
            sounds[4 + count],
            (Sound::BlockVaultCloseShutter as i32, 1.0)
        );
        assert_eq!(
            sounds[5 + count],
            (Sound::BlockVaultRejectRewardedPlayer as i32, 1.0)
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pot_insertion_counts_only_accepted_items_and_never_breaks_tools()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::statistic::StatisticCategory;
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "PotUser")?;
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::DECORATED_POT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        player.set_client_loaded(true);
        player.permission_lvl.store(PermissionLvl::Four);
        player.teleport(Vector3::new(8.5, 64.0, 10.5), None, None, player.world());
        player.get_entity().set_rotation(180.0, 35.0);
        let client = player.client.java().ok_or("missing Java client")?;
        let tool = &Item::IRON_PICKAXE;
        for item in [tool, &Item::EMERALD] {
            player.inventory().set_stack(0, ItemStack::new(1, item));
            client.handle_use_item_on(&player, &use_on_top(pos), &server)?;
        }
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(tool.id)),
            1
        );
        assert_eq!(
            player.get_stat(StatisticCategory::Broken, i32::from(tool.id)),
            0
        );
        assert_eq!(
            player.get_stat(StatisticCategory::Used, i32::from(Item::EMERALD.id)),
            0
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[expect(clippy::too_many_lines)]
    async fn cancelled_placement_resends_blocks_and_hand_slot()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "Builder")?;
        let cancel_interact = Arc::new(CancelInteract(AtomicBool::new(false)));
        let cancel_place = Arc::new(CancelPlace(AtomicBool::new(false), AtomicUsize::new(0)));
        server.plugin_manager.register_blocking(
            cancel_interact.clone(),
            EventPriority::Normal,
            None,
        );
        server
            .plugin_manager
            .register_blocking(cancel_place.clone(), EventPriority::Normal, None);

        let switch_world = Arc::new(SwitchWorld(
            AtomicBool::new(false),
            server.create_world(
                "other-world".into(),
                pumpkin_data::dimension::Dimension::THE_NETHER.clone(),
            ),
        ));
        server
            .plugin_manager
            .register_blocking(switch_world.clone(), EventPriority::Normal, None);

        let clicked = BlockPos::new(8, 63, 8);
        let neighbour = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(clicked.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &clicked,
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        player.set_client_loaded(true);
        player.permission_lvl.store(PermissionLvl::Four);
        player
            .inventory()
            .set_stack(0, ItemStack::new(8, &Item::STONE));
        player.inventory().set_stack(
            PlayerInventory::OFF_HAND_SLOT,
            ItemStack::new(5, &Item::STONE),
        );
        player.teleport(Vector3::new(8.5, 65.0, 9.5), None, None, player.world());

        player
            .watched_section
            .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
                clicked.chunk_position(),
                std::num::NonZero::new(2).unwrap(),
            ));
        player
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(clicked.chunk_position());
        let client = player.client.java().ok_or("missing Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut packet = SUseItemOn {
            hand: VarInt(0),
            position: clicked,
            face: VarInt(BlockDirection::Up.to_index().into()),
            cursor_pos: Vector3::new(0.5, 1.0, 0.5),
            inside_block: false,
            is_against_world_border: false,
            sequence: VarInt(1),
        };

        for (marker, cancel, switches_world, hand, slot, count) in [
            (1, &cancel_interact.0, false, 0, 0, 8),
            (
                2,
                &cancel_place.0,
                false,
                1,
                PlayerInventory::OFF_HAND_SLOT,
                5,
            ),
            (3, &switch_world.0, true, 0, 0, 8),
        ] {
            packet.hand = VarInt(hand);
            cancel.store(true, Ordering::Relaxed);
            // drop what the setup sent so only the answer to the click is read
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            test_support::read_java_packets_through_marker(
                &mut decoder,
                CURRENT_MC_VERSION,
                marker,
            )
            .await?;

            client.handle_use_item_on(&player, &packet, &server)?;

            assert!(client.try_send_packet(&CKeepAlive::new(marker + 10)));
            let answer = test_support::read_java_packets_through_marker(
                &mut decoder,
                CURRENT_MC_VERSION,
                marker + 10,
            )
            .await?;
            let mut slot_update = answer
                .iter()
                .find(|p| p.id == SET_PLAYER_INVENTORY.0)
                .ok_or("used hand slot not resent")?
                .payload
                .as_ref();
            assert_eq!(slot_update.get_var_int()?.0, slot as i32);
            let stack =
                ItemStackSerializer::read_with_version(&mut slot_update, &CURRENT_MC_VERSION)?
                    .to_stack();
            assert_eq!((stack.item, stack.item_count), (&Item::STONE, count));
            let resent: Vec<BlockPos> = answer
                .iter()
                .filter(|p| p.id == BLOCK_UPDATE.0)
                .map(|p| p.payload.as_ref().get_block_pos(&CURRENT_MC_VERSION))
                .collect::<Result<_, _>>()?;
            if switches_world {
                assert!(
                    resent.is_empty(),
                    "blocks of another world resent: {resent:?}"
                );
                player.living_entity.entity.world.store(world.clone());
            } else {
                assert!(
                    resent.contains(&clicked),
                    "clicked block not resent: {resent:?}"
                );
                assert!(
                    resent.contains(&neighbour),
                    "neighbour not resent after cancel {marker}: {resent:?}"
                );
            }
            cancel.store(false, Ordering::Relaxed);
        }
        assert_eq!(cancel_place.1.load(Ordering::Relaxed), 2);
        assert_eq!(world.get_block(&neighbour), &Block::AIR);
        server.shutdown().await;
        Ok(())
    }
}
