#[allow(clippy::wildcard_imports)]
use super::*;
use crate::entity::player::advancement::predicate::CriterionConditions;
use crate::item::items::firework_rocket::FireworkRocketItem;
use crate::item::registry::should_try_block_placement;
use pumpkin_data::block_properties::BlockProperties;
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
        let mut item = inventory.get_slot(slot_index);
        let before = item.clone();
        let item_id = item.item.id;
        let is_boat = server.item_registry.uses_boat_placement(item_id);
        let minecart = server.item_registry.minecart_item(item_id);
        let is_vehicle = !was_spectator && (is_boat || minecart.is_some());
        let is_firework = server
            .item_registry
            .get_pumpkin_item(item_id)
            .is_some_and(|item| item.as_any().is::<FireworkRocketItem>());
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
            } else {
                Self::send_vehicle_build_limit_feedback(player, &world, true);
            }
            self.correct_block_use(player, &world, &position, face);
            return Ok(());
        }

        let source_is_current = || {
            let current = inventory.get_slot(slot_index);
            Arc::ptr_eq(&world, &player.world())
                && player.gamemode.load() == mode
                && inventory.equipment_slot_index(&equipment_slot) == original_slot
                && current.uid == before.uid
                && current.are_equal(&before)
        };
        if !is_vehicle && !is_firework && !was_spectator {
            player.increment_stat(StatisticCategory::Used, i32::from(item_id), 1);
            if !source_is_current() || world.get_block(&position) != block {
                return Ok(());
            }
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
                } else {
                    player.sync_block_state(&world, position);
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

        if !source_is_current() || world.get_block(&position) != block {
            if is_vehicle {
                self.correct_block_use(player, &world, &position, face);
            }
            return Ok(());
        }

        if is_vehicle && !crate::net::vehicle_block_use_is_eligible(player, &world, &position) {
            self.correct_block_use(player, &world, &position, face);
            return Ok(());
        }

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
                sync_used_hand_item(player, hand, slot_index, &before, &item);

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

        let item_result = server
            .item_registry
            .use_on_block(&mut item, player, position, face, cursor_pos, block, server);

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
        }

        if Arc::ptr_eq(&player.world(), &world)
            && (item_result.consumes_action() || !item.are_equal(&before))
        {
            let block = world.get_block(&position);
            trigger_item_used_on_block_advancement(player, &world, &position, block, &before, None);
        }

        if matches!(item_result, BlockActionResult::SuccessServer) {
            player.swing_hand(hand, true);
        }

        sync_used_hand_item(player, hand, slot_index, &before, &item);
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
        match server.block_registry.place_block_with_commit(
            player,
            block,
            server,
            use_item_on,
            use_item_on.position,
            face,
            Some(source_stack),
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
        778 => pumpkin_data::packet::clientbound::play::BLOCK_UPDATE.0,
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

fn sync_used_hand_item(
    player: &Player,
    hand: Hand,
    slot_index: usize,
    before: &ItemStack,
    after: &ItemStack,
) {
    if let Some(stack) = player.commit_used_hand_stack(slot_index, before, after) {
        publish_used_hand_item(player, hand, slot_index, before, &stack);
    }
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
    if before.is_damageable() && after.is_empty() {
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
