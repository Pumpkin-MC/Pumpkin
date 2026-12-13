#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    #[expect(clippy::too_many_lines)]
    pub fn handle_interact(
        &self,
        player: &Arc<Player>,
        interact: &SInteract,
        server: &Arc<Server>,
    ) {
        if !player.has_client_loaded() {
            return;
        }
        player.update_last_action_time();
        let entity_id = interact.entity_id;

        let sneaking = interact.sneaking;
        let player_entity = &player.get_entity();
        if player_entity.is_sneaking() != sneaking {
            player_entity.set_sneaking(sneaking);
        }
        let Ok(action) = ActionType::try_from(interact.r#type.0) else {
            self.try_kick(&TextComponent::text("Invalid action type"));
            return;
        };

        // Resolve the target entity for the event
        let world = player_entity.world.load_full();
        let player_target = world.get_player_by_id(entity_id.0);
        let target: Option<Arc<dyn EntityBase>> = player_target
            .as_ref()
            .map(|p| Arc::clone(p) as Arc<dyn EntityBase>)
            .or_else(|| world.get_entity_by_id(entity_id.0));

        if let Some(target) = target {
            if !player.can_interact_with_entity(target.as_ref(), 1.0) {
                return;
            }
            if player.gamemode.load() == GameMode::Spectator {
                player.camera_target_id.store(Some(entity_id.0));
                player.try_send_client_packet(&CSetCamera::new(entity_id));
                return;
            }
            send_cancellable_blocking! {{
                server;
                PlayerInteractEntityEvent::new(
                    player,
                    Arc::clone(&target),
                    action,
                    interact.target_position,
                    sneaking,
                );

                'after: {
                    if event.target.get_entity().is_removed() {
                        return;
                    }
                    match event.action {
                        ActionType::Attack => {
                            let config = &server.advanced_config.pvp;
                            if !config.enabled {
                                return;
                            }

                            if entity_id.0 == player.entity_id() {
                                self.try_kick(&TextComponent::translate_cross(translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED, translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED, []));
                                return;
                            }

                            if let Some(player_victim) = &player_target {
                                if player_victim.living_entity.health.load() <= 0.0 {
                                    return;
                                }
                                if config.protect_creative
                                    && player_victim.gamemode.load() == GameMode::Creative
                                {
                                    world
                                        .play_sound(
                                            Sound::EntityPlayerAttackNodamage,
                                            SoundCategory::Players,
                                            &player_victim.position(),
                                        )
                                        ;
                                    return;
                                }
                            }
                            player.attack(&event.target);
                        }
                        ActionType::Interact | ActionType::InteractAt => {
                            if event.action == ActionType::InteractAt
                                && let Some(pos) = interact.target_position
                            {
                                let mut at_event = crate::plugin::api::events::player::player_interact_at_entity::PlayerInteractAtEntityEvent::new(
                                    player.clone(),
                                    entity_id.0,
                                    pos.x,
                                    pos.y,
                                    pos.z,
                                    u8::from(interact.hand.map_or(0, |h| h.0) != 0),
                                );
                                at_event = server.plugin_manager.fire_blocking(server, at_event);
                                if at_event.cancelled {
                                    return;
                                }
                            }
                            let packet_hand = interact.hand.map_or(0, |hand| hand.0);
                            let Ok(hand) = pumpkin_util::Hand::from_packet_id(packet_hand) else {
                                return;
                            };
                            let mut stack = player.inventory().get_stack_in_hand(hand);
                            let group = stack
                                .get_use_cooldown()
                                .and_then(|c| c.cooldown_group.clone())
                                .unwrap_or_else(|| stack.item.registry_key.to_string());
                            if player.is_on_cooldown(&group) {
                                return;
                            }
                            let before = stack.clone();
                            let native_interaction = event.target.interact_with_hand_at(
                                player,
                                &mut stack,
                                hand,
                                interact.target_position,
                            );
                            let mut interacted = native_interaction
                                .unwrap_or_else(|| event.target.interact(player, &mut stack));
                            let item_id = before.item.id;
                            if !interacted {
                                interacted = server
                                    .item_registry
                                    .use_on_entity(&mut stack, player, event.target.clone());
                            }
                            if interacted || !stack.are_equal(&before) {
                                let is_baby =
                                    event.target.get_entity().age.load(Ordering::Relaxed) < 0;
                                let player_wearing_safe_armor =
                                    crate::entity::mob::piglin_ai::PiglinAi::is_wearing_safe_armor(
                                        &player.living_entity,
                                    );
                                player.trigger_advancement(
                                    crate::entity::player::advancement::trigger::AdvancementTrigger::PlayerInteractedWithEntity {
                                        entity_type: format!(
                                            "minecraft:{}",
                                            event.target.get_entity().entity_type.resource_name
                                        ),
                                        item_id: before.item.registry_key.to_string(),
                                        is_baby,
                                        player_wearing_safe_armor,
                                    },
                                );
                            }
                            if native_interaction.is_none() && !stack.are_equal(&before) {
                                player.increment_stat(StatisticCategory::Used, item_id as i32, 1);
                                if before.is_damageable() && stack.is_empty() {
                                    player.increment_stat(
                                        StatisticCategory::Broken,
                                        item_id as i32,
                                        1,
                                    );
                                    player.world().send_entity_status(
                                        player.get_entity(),
                                        crate::entity::equipment_break_status(
                                            &crate::entity::hand_equipment_slot(hand),
                                        ),
                                        ActorEventID::None,
                                    );
                                }
                            }
                            player.inventory().set_stack_in_hand(hand, stack.clone());
                            if !stack.are_equal(&before) {
                                let slot_index = match hand {
                                    Hand::Right => {
                                        player.inventory().get_selected_slot() as usize
                                    }
                                    Hand::Left => {
                                        pumpkin_inventory::player::player_inventory::PlayerInventory::OFF_HAND_SLOT
                                    }
                                };
                                player.sync_hand_slot(slot_index, stack);
                            }
                        }
                    }
                }
            }}
        } else {
            // Entity not found
            send_cancellable_blocking! {{
                server;
                PlayerInteractUnknownEntityEvent::new(player, entity_id.0, action);

                'after: {
                    if event.action == ActionType::Attack {
                        error!(
                            "Player id {} interacted with entity id {}, which was not found.",
                            player.entity_id(),
                            event.entity_id
                        );
                        self.try_kick(&TextComponent::translate_cross(translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED, translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED, []));
                    }
                }
            }}
        }
    }
}
