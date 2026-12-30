#[allow(clippy::wildcard_imports)]
use super::*;
use crate::block::BlockPlaceContext;
use crate::entity::player::advancement::predicate::CriterionConditions;
use crate::item::items::firework_rocket::FireworkRocketItem;
use crate::item::registry::{should_defer_use_on_stat, should_try_block_placement};
use pumpkin_data::block_properties::BlockProperties;
use pumpkin_inventory::Inventory;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::java::client::play::CSetPlayerInventory;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_util::text::color::NamedColor;
use pumpkin_util::version::JavaMinecraftVersion;

const BLOCK_HIT_DISTANCE_FROM_CENTER: f64 = 1.000_000_1;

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

        let version = self.version.load();
        let position = use_item_on.position;
        let cursor_pos = use_item_on.cursor_pos;

        if !player.can_interact_with_block_at(&position, 1.0) {
            // TODO: maybe log?
            return Err(BlockPlacingError::BlockOutOfReach);
        }

        let Ok(face) = BlockDirection::try_from(use_item_on.face.0) else {
            return Err(BlockPlacingError::InvalidBlockFace);
        };

        let Ok(hand) = Hand::from_packet_id(use_item_on.hand.0) else {
            return Err(BlockPlacingError::InvalidHand);
        };

        let mode = player.gamemode.load();
        let was_spectator = mode == GameMode::Spectator;
        let inventory = player.inventory();
        let equipment_slot = crate::entity::hand_equipment_slot(hand);
        let original_slot = inventory.equipment_slot_index(&equipment_slot);
        let Some(slot_index) = original_slot else {
            return Ok(());
        };
        let initial = inventory.get_slot(slot_index);
        let item_id = initial.item.id;
        let is_boat = server.item_registry.uses_boat_placement(item_id);
        let minecart = server.item_registry.minecart_item(item_id);
        let is_vehicle = !was_spectator && (is_boat || minecart.is_some());
        let firework = |item_id| {
            server
                .item_registry
                .get_pumpkin_item(item_id)
                .is_some_and(|item| item.as_any().is::<FireworkRocketItem>())
        };
        let is_firework = firework(item_id);
        if is_vehicle
            && ![cursor_pos.x, cursor_pos.y, cursor_pos.z]
                .into_iter()
                .all(|offset| (f64::from(offset) - 0.5).abs() < BLOCK_HIT_DISTANCE_FROM_CENTER)
        {
            return Ok(());
        }
        let entity = &player.get_entity();
        let world = entity.world.load_full();
        // Vehicle placement checks the Java operator list below and again after callbacks.
        if !is_vehicle && world.is_in_spawn_protection(player, &position) {
            player.send_system_message(&TextComponent::translate_cross(
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                [TextComponent::text(player.gameprofile.name.clone())],
            ));
            player.sync_block_state(&world, position);
            resend_hand_slot(player, hand);
            return Ok(());
        }
        let block = world.get_block(&position);
        if is_vehicle && !world.is_in_height_limit(position.0.y) {
            Self::send_vehicle_build_limit_feedback(
                player,
                &world,
                position.0.y > world.get_top_y(),
            );
            return Ok(());
        }
        if is_vehicle && !crate::net::vehicle_block_use_is_eligible(player, &world, &position) {
            if crate::net::vehicle_spawn_is_protected(player, &world, &position) {
                player.send_system_message_raw(
                    &TextComponent::translate(
                        translation::java::BUILD_SPAWN_PROTECTION,
                        [TextComponent::text(position.to_string())],
                    )
                    .color_named(NamedColor::Red),
                    true,
                );
            }
            resend_slot(player, slot_index);
            self.correct_block_use(player, &world, &position, face);
            return Ok(());
        }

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
                if is_vehicle {
                    self.correct_block_use(player, &world, &position, face);
                    resend_slot(player, slot_index);
                } else {
                    resend_use_item_on(player, &world, position, face, hand);
                }
                return Ok(());
            }
        }}

        if was_spectator {
            if Arc::ptr_eq(&world, &player.world())
                && player.gamemode.load() == mode
                && world.get_block(&position) == block
                && let Some(factory) = server
                    .block_registry
                    .get_screen_handler_factory(block, player, &position, server, &world)
            {
                player.open_handled_screen(factory.as_ref(), Some(position));
            }
            return Ok(());
        }

        // Ordinary clicks follow the hand and block after plugin callbacks.
        // Vehicle and firework eligibility belongs to the original interaction.
        let refresh = || {
            if !Arc::ptr_eq(&world, &player.world()) || player.gamemode.load() != mode {
                return None;
            }
            let slot = inventory.equipment_slot_index(&equipment_slot)?;
            let stack = inventory.get_slot(slot);
            let target = world.get_block(&position);
            if is_vehicle || is_firework {
                if slot != slot_index
                    || stack.uid != initial.uid
                    || !stack.are_equal(&initial)
                    || target != block
                {
                    return None;
                }
            } else if server.item_registry.uses_boat_placement(stack.item.id)
                || server.item_registry.minecart_item(stack.item.id).is_some()
                || firework(stack.item.id)
            {
                return None;
            }
            Some((slot, stack, target))
        };
        let Some((mut slot_index, mut before, mut block)) = refresh() else {
            if is_vehicle {
                resend_slot(player, slot_index);
                self.correct_block_use(player, &world, &position, face);
            }
            return Ok(());
        };

        if is_vehicle && !crate::net::vehicle_block_use_is_eligible(player, &world, &position) {
            resend_slot(player, slot_index);
            self.correct_block_use(player, &world, &position, face);
            return Ok(());
        }

        let record_use = !is_vehicle
            && !is_firework
            && !before.is_empty()
            && server
                .item_registry
                .should_record_use_on(before.item, || block);
        let mut defer_item_stat = record_use && should_defer_use_on_stat(before.item, block);
        if record_use && !defer_item_stat {
            crate::item::record_item_use(player, before.item);
            let Some(refreshed) = refresh() else {
                return Ok(());
            };
            // A statistic listener can select an egg. Its use is still pending
            // even though the original item's statistic has already been awarded.
            (slot_index, before, block) = refreshed;
            defer_item_stat = pumpkin_data::entity::entity_from_egg(before.item.id).is_some();
        }
        let original_slot = Some(slot_index);
        let mut item = before.clone();
        let source_is_current = || {
            let current = inventory.get_slot(slot_index);
            Arc::ptr_eq(&world, &player.world())
                && player.gamemode.load() == mode
                && inventory.equipment_slot_index(&equipment_slot) == original_slot
                && current.uid == before.uid
                && current.are_equal(&before)
        };
        let secondary_use = player.get_entity().is_sneaking()
            && (!inventory.held_item().is_empty() || !inventory.off_hand_item().is_empty());
        if !secondary_use {
            let (result, used_item) = Self::call_use_item_on(
                player,
                &position,
                &cursor_pos,
                face,
                &mut item,
                &equipment_slot,
                original_slot,
                &world,
                block,
                server,
            );
            if result.consumes_action() {
                let committed = player.commit_used_hand_stack(slot_index, &before, &item);
                if (used_item || !is_vehicle) && Arc::ptr_eq(&player.world(), &world) {
                    let block = world.get_block(&position);
                    trigger_item_used_on_block_advancement(
                        player,
                        &world,
                        &position,
                        block,
                        &before,
                        is_vehicle.then(|| world.get_block_state_id(&position)),
                    );
                }
                if let Some(stack) = committed {
                    publish_used_hand_item(player, hand, slot_index, &before, &stack);
                }

                if is_vehicle {
                    Self::send_vehicle_block_use_feedback(
                        version, player, &world, hand, &before, &result,
                    );
                    self.correct_block_use(player, &world, &position, face);
                } else if matches!(result, BlockActionResult::SuccessServer) {
                    player.swing_hand(hand, true);
                }
                return Ok(());
            }
        }

        if item.is_empty()
            || !source_is_current()
            || world.get_block(&position) != block
            || (is_vehicle
                && (!item.are_equal(&before)
                    || !crate::net::vehicle_block_use_is_eligible(player, &world, &position)))
        {
            if is_vehicle {
                resend_slot(player, slot_index);
                self.correct_block_use(player, &world, &position, face);
            }
            return Ok(());
        }

        if is_boat {
            // BoatItem.use runs on the separate air-use packet.
            self.correct_block_use(player, &world, &position, face);
            return Ok(());
        }

        if minecart.is_some() {
            let placed_rail = crate::item::items::minecart::MinecartItem::place_from_slot(
                &before, player, hand, slot_index, &world, position,
            );
            if let Some(rail_state) = placed_rail {
                trigger_item_used_on_block_advancement(
                    player,
                    &world,
                    &position,
                    block,
                    &before,
                    Some(rail_state),
                );
                Self::send_vehicle_block_use_feedback(
                    version,
                    player,
                    &world,
                    hand,
                    &before,
                    &BlockActionResult::Success,
                );
            } else {
                resend_slot(player, slot_index);
            }
            self.correct_block_use(player, &world, &position, face);
            return Ok(());
        }

        if is_firework {
            let hit = BlockHitResult {
                face: &face,
                cursor_pos: &cursor_pos,
            };
            let result = FireworkRocketItem::use_from_slot(
                &before,
                slot_index,
                player,
                &world,
                position,
                &hit,
                || source_is_current() && world.get_block(&position) == block,
            );
            if result.consumes_action() && Arc::ptr_eq(&player.world(), &world) {
                let block = world.get_block(&position);
                trigger_item_used_on_block_advancement(
                    player, &world, &position, block, &before, None,
                );
            }
            return Ok(());
        }

        let item_result = server.item_registry.use_on_block_from_slot(
            &mut item,
            player,
            position,
            face,
            cursor_pos,
            block,
            server,
            Some((hand, slot_index)),
        );

        if should_try_block_placement(&item_result)
            && source_is_current()
            && let Some(placed_block) = Block::from_item_id(item.item.id)
        {
            let mut remainder = item.clone();
            if mode != GameMode::Creative {
                remainder.decrement(1);
            }
            let changed = !remainder.are_equal(&before);
            if let Some(target) = Self::place_block(
                player,
                placed_block,
                server,
                use_item_on,
                face,
                &before,
                || {
                    source_is_current()
                        && (!changed
                            || inventory.replace_slot_if_same(
                                slot_index,
                                &before,
                                remainder.clone(),
                            ))
                },
            )? {
                if defer_item_stat {
                    crate::item::record_item_use(player, before.item);
                }
                // Placement callbacks and neighbor updates can replace the placed state.
                self.send_block_correction(player, &world, target);
                if changed {
                    if Arc::ptr_eq(&player.world(), &world) {
                        let block = world.get_block(&position);
                        trigger_item_used_on_block_advancement(
                            player, &world, &position, block, &before, None,
                        );
                    }
                    publish_used_hand_item(player, hand, slot_index, &before, &remainder);
                }
                return Ok(());
            }
            self.correct_block_use(player, &world, &position, face);
            resend_slot(player, slot_index);
        }

        let committed = player.commit_used_hand_stack(slot_index, &before, &item);
        if Arc::ptr_eq(&player.world(), &world)
            && (item_result.consumes_action() || !item.are_equal(&before))
        {
            let block = world.get_block(&position);
            trigger_item_used_on_block_advancement(player, &world, &position, block, &before, None);
        }

        if defer_item_stat && item_result.consumes_action() {
            crate::item::record_item_use(player, before.item);
        }
        if matches!(item_result, BlockActionResult::SuccessServer) {
            player.swing_hand(hand, true);
        }

        if let Some(stack) = committed {
            publish_used_hand_item(player, hand, slot_index, &before, &stack);
        }
        Ok(())
    }

    fn send_vehicle_build_limit_feedback(player: &Player, world: &World, too_high: bool) {
        let (key, limit) = if too_high {
            (translation::java::BUILD_TOOHIGH, world.get_top_y())
        } else {
            (translation::java::BUILD_TOOLOW, world.get_bottom_y())
        };
        player.send_system_message_raw(
            &TextComponent::translate(key, [TextComponent::text(limit.to_string())])
                .color_named(NamedColor::Red),
            true,
        );
    }

    fn send_vehicle_block_use_feedback(
        version: JavaMinecraftVersion,
        player: &Player,
        world: &Arc<World>,
        hand: Hand,
        item: &ItemStack,
        result: &BlockActionResult,
    ) {
        let include_placer = matches!(result, BlockActionResult::SuccessServer);
        if version < JavaMinecraftVersion::V_26_3 {
            if include_placer && Arc::ptr_eq(world, &player.world()) {
                player.swing_hand(hand, true);
            }
            return;
        }
        if !matches!(
            result,
            BlockActionResult::Success | BlockActionResult::SuccessServer
        ) {
            return;
        }

        // Java 26.3 processes the accepted result in both block-feedback branches.
        for _ in 0..2 {
            if !Arc::ptr_eq(world, &player.world()) {
                break;
            }
            player.swing_after_vehicle_interaction(hand, item, include_placer, world);
        }
    }

    fn correct_block_use(
        &self,
        player: &Arc<Player>,
        world: &Arc<World>,
        position: &BlockPos,
        face: BlockDirection,
    ) {
        for target in [*position, position.offset(face.to_offset())] {
            self.send_block_correction(player, world, target);
        }
    }

    fn send_block_correction(&self, player: &Arc<Player>, world: &Arc<World>, target: BlockPos) {
        if !Arc::ptr_eq(world, &player.world()) {
            return;
        }
        let state = world.get_block_state_id(&target);
        let Ok(data) = self.serialize_packet(&CBlockUpdate::new(
            target,
            VarInt(i32::from(state.as_u16())),
        )) else {
            return;
        };
        let Some(observe) = self.outgoing_transform(true) else {
            self.try_enqueue_packet_data(data);
            return;
        };
        let version = self.version.load();
        let player = player.clone();
        let world = world.clone();
        let transform: crate::net::java::Transform = Box::new(move |data| {
            Box::pin(async move {
                let mut frames = observe(data).await;
                let still_here = || Arc::ptr_eq(&world, &player.world());
                let updated = world.get_block_state_id(&target);
                if !still_here() || updated != state {
                    frames.packet = None;
                    frames
                        .extras
                        .retain(|extra| !matches_block_update(extra, version, target));
                    // Re-observe the changed state once on the same writer turn so a
                    // legacy translator can map it before the acknowledgement.
                    if still_here()
                        && let Some(client) = player.client.java()
                        && let Ok(fresh) = client.serialize_packet(&CBlockUpdate::new(
                            target,
                            VarInt(i32::from(updated.as_u16())),
                        ))
                        && let Some(retry) = client.outgoing_transform(true)
                    {
                        let mut replacement = retry(fresh).await;
                        if !still_here() || world.get_block_state_id(&target) != updated {
                            replacement.packet = None;
                            replacement
                                .extras
                                .retain(|extra| !matches_block_update(extra, version, target));
                        }
                        frames.extras.extend(replacement.packet);
                        frames.extras.extend(replacement.extras);
                    }
                }
                frames
            })
        });
        self.try_enqueue_with_projection(data, Some(transform), |_| {});
    }

    #[expect(clippy::too_many_arguments)]
    fn call_use_item_on(
        player: &Arc<Player>,
        position: &BlockPos,
        cursor_pos: &Vector3<f32>,
        face: BlockDirection,
        held_item: &mut ItemStack,
        equipment_slot: &EquipmentSlot,
        vehicle_slot: Option<usize>,
        world: &Arc<World>,
        block: &Block,
        server: &Arc<Server>,
    ) -> (BlockActionResult, bool) {
        let result = server.block_registry.use_with_item_from_slot(
            crate::block::UseWithItemArgs {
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
            vehicle_slot,
        );

        if result.consumes_action() {
            return (result, true);
        }

        if Arc::ptr_eq(&player.world(), world)
            && matches!(result, BlockActionResult::PassToDefaultBlockAction)
            && equipment_slot == &EquipmentSlot::MAIN_HAND
        {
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
                return (result, false);
            }
        }

        (BlockActionResult::Pass, false)
    }

    fn place_block(
        player: &Arc<Player>,
        block: &'static Block,
        server: &Arc<Server>,
        use_item_on: &SUseItemOn,
        face: BlockDirection,
        source_stack: &ItemStack,
        commit_item: impl Fn() -> bool,
    ) -> Result<Option<BlockPos>, BlockPlacingError> {
        match server.block_registry.place_block_with_validated_commit(
            player,
            block,
            server,
            &BlockPlaceContext {
                clicked_pos: use_item_on.position,
                clicked_face: face,
                cursor_pos: use_item_on.cursor_pos,
            },
            source_stack,
            || true,
            commit_item,
        ) {
            Ok(placement) => Ok(placement.map(|(position, _)| position)),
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
    hand: Hand,
) {
    player.sync_block_state(world, position);
    player.sync_block_state(world, position.offset(face.to_offset()));
    resend_hand_slot(player, hand);
}

/// The client already took the item it predicted placing out of the used hand.
fn resend_hand_slot(player: &Player, hand: Hand) {
    let inventory = player.inventory();
    let slot_index = if matches!(hand, Hand::Right) {
        inventory.get_selected_slot() as usize
    } else {
        PlayerInventory::OFF_HAND_SLOT
    };
    resend_slot(player, slot_index);
}

// A callback can select another hotbar slot after the client predicted the debit.
fn resend_slot(player: &Player, slot_index: usize) {
    player.try_send_slot_set_packet(&CSetPlayerInventory::new(
        (slot_index as i32).into(),
        &ItemStackSerializer::from(player.inventory().get_stack(slot_index)),
    ));
}

fn matches_block_update(
    mut payload: &[u8],
    version: JavaMinecraftVersion,
    target: BlockPos,
) -> bool {
    // Historical Java play-state block_update registrations, at the observer's wire version.
    let packet_id = match version.protocol_version() {
        4 | 5 | 47 => 35,
        107..=498 | 735..=754 => 11,
        573..=578 | 755..=758 => 12,
        759..=761 | 764..=769 => 9,
        762 | 763 => 10,
        770..=777 => 8,
        778 | 779 => pumpkin_data::packet::clientbound::play::BLOCK_UPDATE.0,
        _ => return false,
    };
    if !payload.get_var_int().is_ok_and(|id| id.0 == packet_id) {
        return false;
    }
    if version < JavaMinecraftVersion::V_1_8 {
        return payload.get_i32_be().is_ok_and(|x| x == target.0.x)
            && payload.get_u8().is_ok_and(|y| i32::from(y) == target.0.y)
            && payload.get_i32_be().is_ok_and(|z| z == target.0.z)
            && payload.get_var_int().is_ok()
            && payload.len() == 1;
    }
    payload
        .get_block_pos(&version)
        .is_ok_and(|pos| pos == target)
        && payload.get_var_int().is_ok()
        && payload.is_empty()
}

fn trigger_item_used_on_block_advancement(
    player: &Player,
    world: &World,
    position: &BlockPos,
    block: &Block,
    used_item: &ItemStack,
    vehicle_state: Option<pumpkin_data::BlockStateId>,
) {
    let is_smokey = crate::block::blocks::campfire::CampfireBlock::is_smokey_pos(world, position);
    let biome = world.get_biome(position).registry_id;
    if let Some(state_id) = vehicle_state {
        let clicked_block = Block::from_state_id(state_id);
        let block_id = format!("minecraft:{}", clicked_block.name);
        player.trigger_criterion_event(
            "minecraft:item_used_on_block",
            |condition| match condition {
                CriterionConditions::ItemUsedOnBlock(predicate) => {
                    let state = predicate.state_key.as_deref().and_then(|key| {
                        clicked_block
                            .property_values(state_id)
                            .find(|property| property.key().to_str() == key)
                            .map(|property| (key, property.value_str()))
                    });
                    predicate.matches(
                        &block_id,
                        used_item.item.registry_key,
                        state,
                        Some(is_smokey),
                        Some(biome),
                    )
                }
                CriterionConditions::Custom { .. } => true,
                _ => false,
            },
        );
        return;
    }

    let state = pumpkin_data::block_properties::CopperBulbLikeProperties::handles_block_id(
        block.id,
    )
    .then(|| {
        let props = pumpkin_data::block_properties::CopperBulbLikeProperties::from_state_id(
            world.get_block_state(position).id,
        );
        ("lit".to_string(), props.r#lit.to_string())
    });
    player.trigger_advancement(
        crate::entity::player::advancement::trigger::AdvancementTrigger::ItemUsedOnBlock {
            block_id: format!("minecraft:{}", block.name),
            item_id: used_item.item.registry_key.to_string(),
            state,
            smokey: Some(is_smokey),
            biome: Some(biome.to_string()),
        },
    );
}

fn publish_used_hand_item(
    player: &Player,
    hand: Hand,
    slot_index: usize,
    before: &ItemStack,
    after: &ItemStack,
) {
    // Broadcast the break entity status before the slot sync; the client
    // needs the old item texture in the slot for break particles.
    // A transferred tool keeps its item ID at count zero. Durability breakage clears it.
    if before.is_damageable() && after.is_empty() && after.item == &Item::AIR {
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

    player.sync_hand_slot(slot_index, player.inventory().get_slot(slot_index));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pumpkin_data::{
        Advancement, Block, BlockDirection,
        block_properties::{AttachFace, LeverLikeProperties},
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_protocol::{VarInt, java::server::play::SUseItemOn};
    use pumpkin_util::{
        GameMode,
        math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    };
    use pumpkin_world::chunk::ChunkData;

    use crate::{
        block::entities::decorated_pot::DecoratedPotBlockEntity,
        entity::{
            EntityBase,
            player::advancement::{
                ActiveCriterionListener,
                predicate::{CriterionConditions, ItemUsedOnBlockPredicate},
            },
        },
        world::vehicle_tests::{TestResult, java_rider, vehicle_world},
    };

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejected_pot_insert_leaves_simulated_hand_intact() -> TestResult {
        use pumpkin_data::data_component_impl::{EquipmentSlot, MaxStackSizeImpl};
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (player, _peer) = java_rider(&server, &world, "Pot")?;
        let position = BlockPos::new(8, 64, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 64, 8, Block::DECORATED_POT.default_state.id);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let pot = Arc::new(DecoratedPotBlockEntity::new(position));
        world.add_block_entity(pot.clone());
        // Force rejection under the storage lock after the empty-pot preflight.
        let mut held = ItemStack::new(1, &Item::APPLE);
        held.set_data_component(MaxStackSizeImpl { size: 0 });
        super::JavaClient::call_use_item_on(
            &player,
            &position,
            &Vector3::new(0.5, 0.5, 0.5),
            BlockDirection::Up,
            &mut held,
            &EquipmentSlot::MAIN_HAND,
            None,
            &world,
            &Block::DECORATED_POT,
            &server,
        );
        assert_eq!(held.item_count, 1);
        assert!(pot.get_item().is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bookshelf_debits_before_the_statistic_callback() -> TestResult {
        use crate::{
            block::entities::chiseled_bookshelf::ChiseledBookshelfBlockEntity,
            plugin::{
                BoxFuture, EventRwHandler,
                api::events::{
                    EventPriority,
                    player::player_statistic_increment::PlayerStatisticIncrementEvent,
                },
            },
            server::Server,
        };
        use pumpkin_data::data_component_impl::EquipmentSlot;
        use pumpkin_inventory::Inventory;
        struct ReplaceHand(std::sync::atomic::AtomicBool);
        impl EventRwHandler<PlayerStatisticIncrementEvent> for ReplaceHand {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerStatisticIncrementEvent,
            ) -> BoxFuture<'a, ()> {
                let inventory = event.player.inventory();
                self.0.store(
                    inventory.held_item().is_empty(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                inventory.set_held_item(ItemStack::new(1, &Item::APPLE));
                Box::pin(std::future::ready(()))
            }
        }
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (player, _peer) = java_rider(&server, &world, "Reader")?;
        let position = BlockPos::new(8, 64, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 64, 8, Block::CHISELED_BOOKSHELF.default_state.id);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let shelf = Arc::new(ChiseledBookshelfBlockEntity::new(position));
        world.add_block_entity(shelf.clone());
        let observer = Arc::new(ReplaceHand(false.into()));
        server
            .plugin_manager
            .register_blocking(observer.clone(), EventPriority::Normal, None);
        let inventory = player.inventory();
        inventory.set_held_item(ItemStack::new(1, &Item::BOOK));
        let mut held = inventory.held_item();
        super::JavaClient::call_use_item_on(
            &player,
            &position,
            &Vector3::new(0.9, 0.8, 0.0),
            BlockDirection::North,
            &mut held,
            &EquipmentSlot::MAIN_HAND,
            Some(0),
            &world,
            &Block::CHISELED_BOOKSHELF,
            &server,
        );
        assert_eq!(shelf.get_stack(0).item, &Item::BOOK);
        assert!(observer.0.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(inventory.held_item().item, &Item::APPLE);
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn block_correction_matches_current_wire_position() {
        use pumpkin_protocol::ser::NetworkWriteExt;
        use pumpkin_util::version::JavaMinecraftVersion;
        let version = JavaMinecraftVersion::V_26_4_1;
        let target = BlockPos::new(-8, 64, 12);
        let mut frame = Vec::new();
        frame
            .write_var_int(&VarInt(
                pumpkin_data::packet::clientbound::play::BLOCK_UPDATE.0,
            ))
            .unwrap();
        frame.write_block_pos(&target, &version).unwrap();
        frame.write_var_int(&VarInt(1)).unwrap();
        assert!(super::matches_block_update(&frame, version, target));
        assert!(!super::matches_block_update(
            &frame,
            version,
            BlockPos::new(-7, 64, 12)
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn anchor_debits_before_advancement_completion() -> TestResult {
        use crate::{
            plugin::{
                BoxFuture, EventPriority, EventRwHandler,
                api::events::player::player_advancement_done::PlayerAdvancementDoneEvent,
            },
            server::Server,
        };
        use pumpkin_data::block_properties::RespawnAnchorLikeProperties;
        struct ReplaceHand(std::sync::atomic::AtomicU8);
        impl EventRwHandler<PlayerAdvancementDoneEvent> for ReplaceHand {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerAdvancementDoneEvent,
            ) -> BoxFuture<'a, ()> {
                let inventory = event.player.inventory();
                let held = inventory.held_item();
                self.0
                    .store(held.item_count, std::sync::atomic::Ordering::Relaxed);
                inventory.set_held_item(held.copy_with_count(held.item_count));
                Box::pin(std::future::ready(()))
            }
        }
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (player, _peer) = java_rider(&server, &world, "Anchor")?;
        player.get_entity().set_pos(Vector3::new(8.5, 64.0, 7.5));
        let position = BlockPos::new(8, 64, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 64, 8, Block::RESPAWN_ANCHOR.default_state.id);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let advancement = Advancement::ADVENTURE_USE_LODESTONE;
        {
            let mut advancements = player
                .advancements
                .lock()
                .map_err(|_| "Advancement lock poisoned")?;
            advancements.set_player(&player);
            advancements.active_listeners.insert(
                "minecraft:item_used_on_block",
                vec![ActiveCriterionListener {
                    advancement,
                    criterion: "use_lodestone",
                    conditions: Arc::new(CriterionConditions::ItemUsedOnBlock(
                        ItemUsedOnBlockPredicate::from_value(&serde_json::Value::Null),
                    )),
                }],
            )
        };

        let observer = Arc::new(ReplaceHand(0.into()));
        server
            .plugin_manager
            .register_blocking(observer.clone(), EventPriority::Normal, None);
        let stack = ItemStack::new(2, &Item::GLOWSTONE);
        player.inventory().set_held_item(stack.clone());
        player
            .client
            .java()
            .ok_or("Java client")?
            .handle_use_item_on(
                &player,
                &SUseItemOn {
                    hand: VarInt(0),
                    position,
                    face: VarInt(i32::from(BlockDirection::Up.to_index())),
                    cursor_pos: Vector3::new(0.5, 0.5, 0.5),
                    inside_block: false,
                    is_against_world_border: false,
                    sequence: VarInt(1),
                },
                &server,
            )
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            RespawnAnchorLikeProperties::from_state_id(world.get_block_state_id(&position)).charges,
            1
        );
        assert!(player.has_advancement(advancement));
        assert_eq!(observer.0.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_ne!(player.inventory().held_item().uid, stack.uid);
        assert_eq!(player.inventory().held_item().item_count, 1);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn creative_boat_awards_advancement_only_for_item_use() -> TestResult {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let (player, _peer) = java_rider(&server, &world, "Notch")?;
        let client = player.client.java().ok_or("Missing Java client")?;
        player.gamemode.store(GameMode::Creative);
        player.get_entity().set_pos(Vector3::new(8.5, 64.0, 7.5));

        let chunk = ChunkData::empty_sync(0, 0);
        let lever_position = BlockPos::new(8, 64, 8);
        let pot_position = BlockPos::new(9, 64, 8);
        let mut lever = LeverLikeProperties::default(&Block::LEVER);
        lever.face = AttachFace::Floor;
        lever.powered = false;
        let lever_state = lever.to_state_id(&Block::LEVER);
        chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(8, 64, 8, lever_state);
        chunk.set_block_absolute_y(9, 64, 8, Block::DECORATED_POT.default_state.id);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
        let pot = Arc::new(DecoratedPotBlockEntity::new(pot_position));
        world.add_block_entity(pot.clone());

        let advancement = Advancement::ADVENTURE_USE_LODESTONE;
        {
            let mut advancements = player
                .advancements
                .lock()
                .map_err(|_| "Advancement lock poisoned")?;
            advancements.set_player(&player);
            // Listen for every item-on-block event so the lever would award this criterion too.
            advancements.active_listeners.insert(
                "minecraft:item_used_on_block",
                vec![ActiveCriterionListener {
                    advancement,
                    criterion: "use_lodestone",
                    conditions: Arc::new(CriterionConditions::ItemUsedOnBlock(
                        ItemUsedOnBlockPredicate::from_value(&serde_json::Value::Null),
                    )),
                }],
            )
        };

        let boat = ItemStack::new(1, &Item::OAK_BOAT);
        player.inventory().set_held_item(boat.clone());
        let interact = |position, sequence| {
            client
                .handle_use_item_on(
                    &player,
                    &SUseItemOn {
                        hand: VarInt(0),
                        position,
                        face: VarInt(i32::from(BlockDirection::Up.to_index())),
                        cursor_pos: Vector3::new(0.5, 0.5, 0.5),
                        inside_block: false,
                        is_against_world_border: false,
                        sequence: VarInt(sequence),
                    },
                    &server,
                )
                .map_err(|error| format!("Block interaction failed: {error:?}"))?;
            let held = player.inventory().held_item();
            assert_eq!(held.uid, boat.uid);
            assert!(held.are_equal(&boat));
            Ok::<_, Box<dyn std::error::Error>>(())
        };

        assert!(!player.has_advancement(advancement));
        interact(lever_position, 1)?;
        assert!(
            LeverLikeProperties::from_state_id(world.get_block_state_id(&lever_position)).powered
        );
        assert!(!player.has_advancement(advancement));

        assert!(pot.get_item().is_none());
        interact(pot_position, 2)?;
        assert!(pot.get_item().is_some_and(|item| item.are_equal(&boat)));
        assert!(player.has_advancement(advancement));
        world.level.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod interaction_tests {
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
    use pumpkin_inventory::Inventory;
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
            Box::pin(async move {
                event.cancelled = self.0.load(Ordering::Relaxed);
                if !event.cancelled && matches!(event.hand, Hand::Right) {
                    event
                        .player
                        .inventory()
                        .set_stack(0, ItemStack::new(3, &Item::DIRT));
                }
            })
        }
    }

    struct CancelPlace(AtomicBool, AtomicUsize, AtomicBool);
    impl EventRwHandler<BlockPlaceEvent> for CancelPlace {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.1.fetch_add(1, Ordering::Relaxed);
                if self.2.load(Ordering::Relaxed) {
                    event.player.inventory().set_selected_slot(1);
                }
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
    #[expect(
        clippy::too_many_lines,
        reason = "Check the cancelled click, inventory and both block corrections on the same stream"
    )]
    async fn cancelled_placement_resends_blocks_and_hand_slot()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "Builder")?;
        let cancel_interact = Arc::new(CancelInteract(AtomicBool::new(false)));
        let cancel_place = Arc::new(CancelPlace(
            AtomicBool::new(false),
            AtomicUsize::new(0),
            AtomicBool::new(false),
        ));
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

        for (marker, cancel, switches_world, hand, slot, expected) in [
            (1, &cancel_interact.0, false, 0, 0, (&Item::STONE, 8)),
            (
                2,
                &cancel_place.0,
                false,
                1,
                PlayerInventory::OFF_HAND_SLOT,
                (&Item::STONE, 5),
            ),
            (3, &switch_world.0, true, 0, 0, (&Item::DIRT, 3)),
            (4, &cancel_place.2, false, 0, 0, (&Item::DIRT, 3)),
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

            if marker == 1 {
                assert_eq!(
                    player.get_stat(
                        pumpkin_data::statistic::StatisticCategory::Used,
                        i32::from(Item::STONE.id)
                    ),
                    0
                );
            }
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
            assert_eq!((stack.item, stack.item_count), expected);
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
        assert_eq!(player.inventory().get_stack(0).item.id, Item::DIRT.id);
        assert_eq!(cancel_place.1.load(Ordering::Relaxed), 3);
        assert_eq!(player.inventory().get_selected_slot(), 1);
        assert_eq!(world.get_block(&neighbour), &Block::AIR);
        server.shutdown().await;
        Ok(())
    }
}
