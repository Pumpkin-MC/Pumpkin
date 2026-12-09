#[allow(clippy::wildcard_imports)]
use super::*;
use crate::item::registry::should_try_block_placement;
use pumpkin_data::block_properties::BlockProperties;
use pumpkin_util::{text::color::NamedColor, version::JavaMinecraftVersion};

const BLOCK_HIT_DISTANCE_FROM_CENTER: f64 = 1.000_000_1;

enum BlockUse {
    WithItem,
    Default,
}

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

        let mut should_try_decrement = false;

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

        if player.gamemode.load() == GameMode::Spectator {
            let entity = &player.get_entity();
            let world = entity.world.load_full();
            let block = world.get_block(&position);

            let event = PlayerInteractEvent::new(
                player,
                InteractAction::RightClickBlock,
                block,
                Some(position),
            );

            send_cancellable_blocking! {{
                server;
                event;
                'cancelled: {
                    let state_id = world.get_block_state_id(&position);
                    player.try_send_client_packet(&CBlockUpdate::new(
                        position,
                        VarInt(i32::from(state_id.as_u16())),
                    ));
                    return Ok(());
                }
            }}

            if let Some(factory) = server
                .block_registry
                .get_screen_handler_factory(block, player, &position, server, &world)
            {
                player.open_handled_screen(factory.as_ref(), Some(position));
            }
            return Ok(());
        }

        let inventory = player.inventory();
        let held_item = inventory.held_item();
        let off_hand_item = inventory.off_hand_item();
        let held_item_empty = held_item.is_empty();
        let off_hand_item_empty = off_hand_item.is_empty();

        let mut item = inventory.get_stack_in_hand(hand);
        let before = item.clone();
        if server.item_registry.uses_boat_placement(before.item.id) {
            self.use_block_with_boat(player, use_item_on, server, hand, face, &before);
            return Ok(());
        }
        let item_id = item.item.id;
        player.increment_stat(StatisticCategory::Used, item_id as i32, 1);

        let entity = &player.get_entity();
        let world = entity.world.load_full();
        let block = world.get_block(&position);

        let event = PlayerInteractEvent::new(
            player,
            InteractAction::RightClickBlock,
            block,
            Some(position),
        );

        send_cancellable_blocking! {{
            server;
            event;
            'cancelled: {
                let state_id = world.get_block_state_id(&position);
                player.try_send_client_packet(&CBlockUpdate::new(
                    position,
                    VarInt(i32::from(state_id.as_u16())),
                ));
                return Ok(());
            }
        }}

        let equipment_slot = if matches!(hand, Hand::Right) {
            EquipmentSlot::MAIN_HAND
        } else {
            EquipmentSlot::OFF_HAND
        };

        let slot_index = if matches!(hand, Hand::Right) {
            inventory.get_selected_slot() as usize
        } else {
            PlayerInventory::OFF_HAND_SLOT
        };

        let sneaking = player.get_entity().is_sneaking();

        // Code based on the java class ServerPlayerInteractionManager
        if !(sneaking && (!held_item_empty || !off_hand_item_empty))
            && let Some((result, _)) = Self::call_use_item_on(
                player,
                &position,
                &cursor_pos,
                face,
                &mut item,
                &equipment_slot,
                &world,
                block,
                server,
            )
        {
            trigger_item_used_on_block_advancement(player, &world, &position, block, &before);
            sync_used_hand_item(player, hand, slot_index, &before, item);

            if matches!(result, BlockActionResult::SuccessServer) {
                player.swing_hand(hand, true);
            }
            return Ok(());
        }

        if item.is_empty() {
            // TODO item cool down
            // If the hand is empty we stop here
            return Ok(());
        }

        let item_result = server
            .item_registry
            .use_on_block(&mut item, player, position, face, cursor_pos, block, server);

        if should_try_block_placement(&item_result) {
            // Check if the item is a block, because not every item can be placed :D
            let item_id = item.item.id;
            if let Some(block) = Block::from_item_id(item_id) {
                should_try_decrement =
                    Self::run_is_block_place(player, block, server, use_item_on, position, face)?;
            }
        }

        if should_try_decrement {
            // TODO: Config
            // Decrease block count
            if player.gamemode.load() != GameMode::Creative {
                item.decrement(1);
            }
        }

        if item_result.consumes_action() || !item.are_equal(&before) {
            trigger_item_used_on_block_advancement(player, &world, &position, block, &before);
        }

        if matches!(item_result, BlockActionResult::SuccessServer) {
            player.swing_hand(hand, true);
        }

        sync_used_hand_item(player, hand, slot_index, &before, item);

        Ok(())
    }

    fn use_block_with_boat(
        &self,
        player: &Arc<Player>,
        packet: &SUseItemOn,
        server: &Arc<Server>,
        hand: Hand,
        face: BlockDirection,
        source: &ItemStack,
    ) {
        let position = packet.position;
        let cursor = packet.cursor_pos;
        if ![cursor.x, cursor.y, cursor.z]
            .into_iter()
            .all(|offset| (f64::from(offset) - 0.5).abs() < BLOCK_HIT_DISTANCE_FROM_CENTER)
        {
            return;
        }

        let inventory = player.inventory();
        let equipment_slot = crate::entity::hand_equipment_slot(hand);
        let Some(slot) = inventory.equipment_slot_index(&equipment_slot) else {
            return;
        };
        let world = player.world();
        if !world.is_in_height_limit(position.0.y) {
            let (key, limit) = if position.0.y > world.get_top_y() {
                (translation::java::BUILD_TOOHIGH, world.get_top_y())
            } else {
                (translation::java::BUILD_TOOLOW, world.get_bottom_y())
            };
            player.send_system_message_raw(
                &TextComponent::translate(key, [TextComponent::text(limit.to_string())])
                    .color_named(NamedColor::Red),
                true,
            );
            return;
        }

        let block = world.get_block(&position);
        let is_current = || {
            let item = inventory.get_slot(slot);
            crate::net::vehicle_block_use_is_eligible(player, &world, &position)
                && player.gamemode.load() != GameMode::Spectator
                && world.get_block(&position) == block
                && inventory.equipment_slot_index(&equipment_slot) == Some(slot)
                && item.uid == source.uid
                && item.are_equal(source)
        };
        if crate::net::vehicle_spawn_is_protected(player, &world, &position) {
            player.send_system_message_raw(
                &TextComponent::translate(
                    translation::java::BUILD_SPAWN_PROTECTION,
                    [TextComponent::text(position.to_string())],
                )
                .color_named(NamedColor::Red),
                true,
            );
        } else if is_current() {
            let event = PlayerInteractEvent::new(
                player,
                InteractAction::RightClickBlock,
                block,
                Some(position),
            );
            let event = server.plugin_manager.fire_blocking(server, event);
            if !event.cancelled && is_current() && !player.get_entity().is_sneaking() {
                let mut held = source.clone();
                if let Some((result, block_use)) = Self::call_use_item_on(
                    player,
                    &position,
                    &cursor,
                    face,
                    &mut held,
                    &equipment_slot,
                    &world,
                    block,
                    server,
                ) {
                    let unchanged = held.are_equal(source);
                    if unchanged || inventory.replace_slot_if_same(slot, source, held.clone()) {
                        if !unchanged {
                            player.sync_hand_slot(slot, held);
                        }
                        if matches!(block_use, BlockUse::WithItem) {
                            trigger_item_used_on_block_advancement(
                                player, &world, &position, block, source,
                            );
                        }
                    }
                    Self::swing_after_boat_block_use(
                        self.version.load(),
                        player,
                        &world,
                        hand,
                        source,
                        &result,
                    );
                }
            }
        }

        // Boats are placed by the separate air-use packet. Correct both blocks from this interaction.
        for target in [position, position.offset(face.to_offset())] {
            if !Arc::ptr_eq(&world, &player.world()) {
                break;
            }
            player.try_send_client_packet(&CBlockUpdate::new(
                target,
                i32::from(world.get_block_state_id(&target).as_u16()).into(),
            ));
        }
    }

    fn swing_after_boat_block_use(
        version: JavaMinecraftVersion,
        player: &Player,
        world: &Arc<World>,
        hand: Hand,
        source: &ItemStack,
        result: &BlockActionResult,
    ) {
        if !Arc::ptr_eq(world, &player.world()) {
            return;
        }
        let include_placer = matches!(result, BlockActionResult::SuccessServer);
        if version < JavaMinecraftVersion::V_26_3 {
            if include_placer {
                player.swing_hand(hand, true);
            }
        } else if include_placer || matches!(result, BlockActionResult::Success) {
            // Java 26.3 processes the accepted result in both block-feedback branches.
            for _ in 0..2 {
                if !Arc::ptr_eq(world, &player.world()) {
                    break;
                }
                player.swing_after_vehicle_interaction(hand, source, include_placer, world);
            }
        }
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
    ) -> Option<(BlockActionResult, BlockUse)> {
        let result = server.block_registry.use_with_item(
            block,
            player,
            position,
            &BlockHitResult {
                face: &face,
                cursor_pos,
            },
            held_item,
            equipment_slot,
            server,
            world,
        );

        if result.consumes_action() {
            return Some((result, BlockUse::WithItem));
        }

        if matches!(result, BlockActionResult::PassToDefaultBlockAction)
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
                return Some((result, BlockUse::Default));
            }
        }

        None
    }

    fn run_is_block_place(
        player: &Arc<Player>,
        block: &'static Block,
        server: &Arc<Server>,
        use_item_on: &SUseItemOn,
        location: BlockPos,
        face: BlockDirection,
    ) -> Result<bool, BlockPlacingError> {
        match server
            .block_registry
            .place_block(player, block, server, use_item_on, location, face)
        {
            Ok(Some((final_block_pos, new_state))) => {
                player.try_send_client_packet(&CBlockUpdate::new(
                    final_block_pos,
                    VarInt(i32::from(new_state.as_u16())),
                ));
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(crate::block::registry::BlockPlacingError::InvalidGamemode) => {
                Err(BlockPlacingError::InvalidGamemode)
            }
            Err(crate::block::registry::BlockPlacingError::BlockOutOfWorld) => {
                Err(BlockPlacingError::BlockOutOfWorld)
            }
        }
    }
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
    after: ItemStack,
) {
    if after.are_equal(before) {
        return;
    }

    // Broadcast the break entity status before the slot sync; the client
    // needs the old item texture in the slot for break particles.
    if before.is_damageable() && after.is_empty() {
        let slot = if slot_index == player.inventory.get_selected_slot() as usize {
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

    player.inventory().set_stack_in_hand(hand, after.clone());
    player.sync_hand_slot(slot_index, after);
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
