#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub(crate) fn handle_interact(
        &self,
        player: &Arc<Player>,
        interact: &SInteract,
        server: &Arc<Server>,
        regions: &mut crate::world::PacketRegions<'_>,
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
            .or_else(|| world.get_entity_or_part(entity_id.0));

        if let Some(target) = target {
            let in_range = |action, target: &dyn EntityBase| match action {
                ActionType::Attack => player.can_interact_with_entity(target, 1.0),
                ActionType::Interact | ActionType::InteractAt => player.can_use_entity(target),
            };
            if !in_range(action, target.as_ref()) {
                return;
            }
            if player.gamemode.load() == GameMode::Spectator {
                player.camera_target_id.store(Some(entity_id.0));
                player.try_send_client_packet(&CSetCamera::new(entity_id));
                return;
            }
            let event = server.plugin_manager.fire_blocking(
                server,
                PlayerInteractEntityEvent::new(
                    player,
                    Arc::clone(&target),
                    action,
                    interact.target_position,
                    sneaking,
                ),
            );
            if !event.cancelled && can_route_target(&target, &event.target) {
                if event.action == ActionType::Attack
                    && server.advanced_config.pvp.enabled
                    && action == ActionType::Attack
                    && Arc::ptr_eq(&target, &event.target)
                    && super::attack::is_invalid_attack_target(player, event.target.as_ref())
                {
                    self.try_kick(&TextComponent::translate_cross(
                        translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED,
                        translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED,
                        [],
                    ));
                    return;
                }
                Self::finish_interaction(
                    player,
                    interact,
                    event.target,
                    event.action,
                    server,
                    regions,
                );
            }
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

    pub(crate) fn finish_interaction(
        player: &Arc<Player>,
        interact: &SInteract,
        target: Arc<dyn EntityBase>,
        action: ActionType,
        server: &Arc<Server>,
        regions: &mut crate::world::PacketRegions<'_>,
    ) {
        if action == ActionType::Attack {
            if server.advanced_config.pvp.enabled {
                Self::finish_attack(player, interact.entity_id.0, target, server, regions);
            }
            return;
        }
        if !player.has_client_loaded() || player.gamemode.load() == GameMode::Spectator {
            return;
        }
        let Some(target) = regions.interaction_target(target, action) else {
            return;
        };
        if !valid_target(player, interact.entity_id.0, &target)
            || !player.can_use_entity(target.as_ref())
        {
            return;
        }
        if action == ActionType::InteractAt
            && let Some(pos) = interact.target_position
        {
            let mut at_event = crate::plugin::api::events::player::player_interact_at_entity::PlayerInteractAtEntityEvent::new(
                player.clone(),
                target.get_entity().entity_id,
                pos.x,
                pos.y,
                pos.z,
                u8::from(interact.hand.map_or(0, |h| h.0) != 0),
            );
            at_event = server.plugin_manager.fire_blocking(server, at_event);
            if at_event.cancelled
                || !valid_target(player, interact.entity_id.0, &target)
                || !player.can_use_entity(target.as_ref())
            {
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
        let native_interaction = target.interact_with_hand(player, &mut stack, hand);
        let mut interacted =
            native_interaction.unwrap_or_else(|| target.interact(player, &mut stack));
        let item_id = before.item.id;
        if !interacted {
            interacted = server
                .item_registry
                .use_on_entity(&mut stack, player, &target);
        }
        if interacted || !stack.are_equal(&before) {
            player.trigger_interacted_with_entity(target.get_entity(), &before);
        }
        if native_interaction.is_none() && !stack.are_equal(&before) {
            player.increment_stat(StatisticCategory::Used, item_id as i32, 1);
            if before.is_damageable() && stack.is_empty() {
                player.increment_stat(StatisticCategory::Broken, item_id as i32, 1);
                player.world().send_entity_status(
                    player.get_entity(),
                    crate::entity::equipment_break_status(&crate::entity::hand_equipment_slot(
                        hand,
                    )),
                    ActorEventID::None,
                );
            }
        }
        player.inventory().set_stack_in_hand(hand, stack);
    }
}

// Retries keep the packet ID and the chosen target. Only the original object
// can use that ID to skip the replacement checks.
pub(super) fn can_route_target(
    original: &Arc<dyn EntityBase>,
    target: &Arc<dyn EntityBase>,
) -> bool {
    !target.get_entity().is_removed()
        && (Arc::ptr_eq(original, target)
            || original.get_entity().entity_id != target.get_entity().entity_id)
}

pub(super) fn valid_target(
    player: &Player,
    original_id: i32,
    target: &Arc<dyn EntityBase>,
) -> bool {
    let entity = target.get_entity();
    if entity.is_removed() {
        return false;
    }
    if entity.entity_id == original_id {
        return true;
    }
    let world = player.world();
    entity.entity_id != player.entity_id()
        && Arc::ptr_eq(&world, &entity.world.load_full())
        && world
            .get_entity_or_part(entity.entity_id)
            .is_some_and(|live| Arc::ptr_eq(&live, target))
        && target
            .get_living_entity()
            .is_none_or(crate::entity::living::LivingEntity::is_alive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::{Entity, passive::cow::CowEntity},
        test_support::TestWorld,
    };
    use pumpkin_data::entity::EntityType;

    #[test]
    fn another_entity_cannot_use_the_original_targets_id() {
        let world = TestWorld::new();
        let id = Entity::reserve_ids(1);
        let cow = || -> Arc<dyn EntityBase> {
            CowEntity::new(Entity::from_uuid_with_id(
                id,
                uuid::Uuid::new_v4(),
                world.clone(),
                Vector3::default(),
                &EntityType::COW,
            ))
        };
        let original = cow();
        assert!(can_route_target(&original, &original));
        assert!(!can_route_target(&original, &cow()));
    }
}
