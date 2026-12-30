#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub(crate) fn handle_attack(
        &self,
        player: &Arc<Player>,
        attack: &SAttack,
        server: &Arc<Server>,
        regions: &mut crate::world::PacketRegions<'_>,
    ) {
        if !player.has_client_loaded() || player.gamemode.load() == GameMode::Spectator {
            return;
        }
        player.update_last_action_time();
        let entity_id = attack.entity_id;
        let player_entity = &player.get_entity();
        let world = player_entity.world.load_full();

        let player_target = world.get_player_by_id(entity_id.0);
        let target: Option<Arc<dyn EntityBase>> = player_target
            .as_ref()
            .map(|p| Arc::clone(p) as Arc<dyn EntityBase>)
            .or_else(|| world.get_entity_or_part(entity_id.0));
        // Vanilla ignores a target that is gone, like a cart broken by the previous hit.
        let Some(target) = target else {
            server.plugin_manager.fire_blocking(
                server,
                PlayerInteractUnknownEntityEvent::new(player, entity_id.0, ActionType::Attack),
            );
            return;
        };
        // TODO: vanilla `handleAttack` ignores targets outside the world border and
        // `PIERCING_WEAPON` main hands, and checks `isWithinAttackRange` (the weapon's
        // `ATTACK_RANGE`) with a 3.0 buffer.
        if !player.can_interact_with_entity(target.as_ref(), 1.0) {
            return;
        }
        if is_invalid_attack_target(player, target.as_ref()) {
            self.try_kick(&TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_ENTITY_ATTACKED,
                [],
            ));
            warn!(
                "Player {} tried to attack an invalid entity",
                player.gameprofile.name
            );
            return;
        }
        let event = server.plugin_manager.fire_blocking(
            server,
            PlayerInteractEntityEvent::new(
                player,
                Arc::clone(&target),
                ActionType::Attack,
                None,
                player_entity.is_sneaking(),
            ),
        );
        let config = &server.advanced_config.pvp;
        if event.cancelled || event.action != ActionType::Attack || !config.enabled {
            return;
        }
        if super::interact::can_route_target(&target, &event.target) {
            Self::finish_attack(player, entity_id.0, event.target, server, regions);
        }
    }

    pub(crate) fn finish_attack(
        player: &Arc<Player>,
        original_id: i32,
        target: Arc<dyn EntityBase>,
        server: &Arc<Server>,
        regions: &mut crate::world::PacketRegions<'_>,
    ) {
        // The target's region may have been busy when the plugin returned.
        if !player.has_client_loaded() || player.gamemode.load() == GameMode::Spectator {
            return;
        }
        let Some(target) = regions.interaction_target(target, ActionType::Attack) else {
            return;
        };
        let world = player.world();
        let config = &server.advanced_config.pvp;
        if !super::interact::valid_target(player, original_id, &target)
            || is_invalid_attack_target(player, target.as_ref())
        {
            return;
        }
        if let Some(player_victim) = target.get_player() {
            if player_victim.living_entity.health.load() <= 0.0 {
                return;
            }
            if config.protect_creative && player_victim.gamemode.load() == GameMode::Creative {
                world.play_sound(
                    Sound::EntityPlayerAttackNodamage,
                    SoundCategory::Players,
                    &player_victim.position(),
                );
                return;
            }
        }
        player.attack(&target);
    }
}

/// Vanilla `handleAttack`: items, experience orbs, the player itself and arrows that can't be
/// hit are never valid targets.
pub(super) fn is_invalid_attack_target(player: &Player, target: &dyn EntityBase) -> bool {
    let target_entity = target.get_entity();
    let entity_type = target_entity.entity_type;
    target_entity.entity_id == player.entity_id()
        || entity_type == &pumpkin_data::entity::EntityType::ITEM
        || entity_type == &pumpkin_data::entity::EntityType::EXPERIENCE_ORB
        || (crate::entity::projectile::abstract_arrow::is_abstract_arrow(entity_type)
            && !pumpkin_data::tag::Taggable::has_tag(
                entity_type,
                &pumpkin_data::tag::EntityType::MINECRAFT_REDIRECTABLE_PROJECTILE,
            ))
}
