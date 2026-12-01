use std::sync::{Arc, atomic::Ordering::Relaxed};

use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{data_component_impl::EquipmentSlot, game_event::GameEvent, sound::Sound};
use pumpkin_util::math::{cos, sin, vector3::Vector3};
use pumpkin_world::clip::{ClipBlock, ClipContext, ClipFluid};

use super::{CreakingEntity, ai};
use crate::{
    entity::{EntityBase, mob::Mob, player::Player},
    plugin::api::events::entity::entity_target::TargetReason,
    world::World,
};

pub(super) const MAX_GAZE_RANGE: f64 = 128.0;
const ACTIVATION_DISTANCE_SQUARED: f64 = 144.0;
const MAX_PLAYER_STUCK_COUNTER: i32 = 4;
const NORMALIZATION_EPSILON: f64 = 1.0e-5f32 as f64;

impl CreakingEntity {
    fn is_looking_at_me(&self, player: &Player) -> bool {
        let entity = self.get_entity();
        let world = entity.world.load();
        let player_entity = player.get_entity();
        if !Arc::ptr_eq(&world, &player_entity.world.load()) {
            return false;
        }

        let position = entity.pos.load();
        let viewer_position = player_entity.pos.load();
        let eyes = viewer_position.add_raw(0.0, player_entity.get_eye_height(), 0.0);
        let descending = player_entity.is_descending();
        let pitch = player_entity.pitch.load().to_radians();
        let yaw = -player_entity.head_yaw.load().to_radians();
        let pitch_cos = cos(pitch);
        let view = Vector3::new(
            f64::from(sin(yaw) * pitch_cos),
            f64::from(-sin(pitch)),
            f64::from(cos(yaw) * pitch_cos),
        )
        .normalize();
        let eye_y = entity.get_eye_y();
        let feet_y = position.y + 0.5 * f64::from(entity.scale.load());
        let mid_y = position.y.midpoint(eye_y);
        [eye_y, feet_y, mid_y].into_iter().any(|y| {
            let point = Vector3::new(position.x, y, position.z);
            let offset = point - eyes;
            let distance_squared = offset.length_squared();
            distance_squared >= NORMALIZATION_EPSILON.powi(2)
                && distance_squared <= MAX_GAZE_RANGE.powi(2)
                && view.dot(&offset.normalize()) > 0.5
                && world
                    .clip(
                        &ClipContext::new(eyes, point, ClipBlock::Visual, ClipFluid::None)
                            .with_visual_viewer(viewer_position.y, descending),
                    )
                    .is_miss()
        })
    }

    fn is_player_disguised(player: &Player) -> bool {
        let equipment = player
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        equipment
            .equipment
            .get(&EquipmentSlot::HEAD)
            .is_some_and(|head| {
                !head.is_empty()
                    && head
                        .item
                        .has_tag(&tag::Item::MINECRAFT_GAZE_DISGUISE_EQUIPMENT)
            })
    }

    fn check_can_move(&self, world: &World) -> bool {
        let active = self.is_active();
        let position = self.get_entity().pos.load();
        let mut has_potential_target = false;
        for player in ai::nearest_players(self) {
            if !self.can_attack(player.as_ref()) || self.considers_entity_as_ally(player.as_ref()) {
                continue;
            }
            has_potential_target = true;
            if active && Self::is_player_disguised(&player) || !self.is_looking_at_me(&player) {
                continue;
            }
            if active {
                return false;
            }
            if position.squared_distance_to_vec(&player.get_entity().pos.load())
                < ACTIVATION_DISTANCE_SQUARED
            {
                let accepted = self.set_mob_target(Some(player), TargetReason::ClosestPlayer);
                if !self.is_live_in_world(world) {
                    return self.can_move();
                }
                if accepted && self.mob_entity.stored_target().is_some() {
                    self.update_active_state(world, true, Sound::EntityCreakingActivate);
                    return false;
                }
            }
        }

        if !has_potential_target && active {
            let accepted = self.set_mob_target(None, TargetReason::ForgotTarget);
            if self.is_live_in_world(world) && accepted && self.mob_entity.stored_target().is_none()
            {
                self.update_active_state(world, false, Sound::EntityCreakingDeactivate);
            }
        }
        true
    }

    fn update_active_state(&self, world: &World, active: bool, sound: Sound) {
        self.emit_entity_action();
        if !self.is_live_in_world(world) {
            return;
        }
        self.make_sound(sound);
        if self.is_live_in_world(world) {
            self.set_is_active(active);
        }
    }

    pub(super) fn update_gaze(&self) {
        let world = self.get_entity().world.load_full();
        let now_can_move = self.check_can_move(&world);
        if now_can_move == self.can_move() || !self.is_live_in_world(&world) {
            return;
        }
        self.emit_entity_action();
        if !self.is_live_in_world(&world) {
            return;
        }
        if now_can_move {
            self.make_sound(Sound::EntityCreakingUnfreeze);
        } else {
            self.mob_entity.stop_in_place();
            self.make_sound(Sound::EntityCreakingFreeze);
        }
        if self.is_live_in_world(&world) {
            self.set_can_move(now_can_move);
        }
    }

    pub fn player_is_stuck_in_you(&self) -> bool {
        let bounds = self.get_entity().bounding_box.load();
        if ai::nearest_players(self)
            .into_iter()
            .any(|player| bounds.contains(player.eye_position()))
        {
            self.player_stuck_counter.fetch_add(1, Relaxed) >= MAX_PLAYER_STUCK_COUNTER
        } else {
            self.player_stuck_counter.store(0, Relaxed);
            false
        }
    }

    pub(super) fn emit_entity_action(&self) {
        self.get_entity()
            .emit_own_game_event(self, GameEvent::EntityAction);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::GameMode;
    use pumpkin_world::chunk::ChunkData;

    use super::*;
    use crate::{
        entity::{
            Entity,
            ai::{brain::memory::types, test_support::server},
        },
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::{
                EventPriority, entity::entity_target::EntityTargetEvent,
                world::generic_game::GenericGameEvent,
            },
        },
        server::Server,
    };

    #[derive(Default)]
    struct GazeObserver {
        actions: AtomicUsize,
    }

    impl EventRwHandler<EntityTargetEvent> for GazeObserver {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut EntityTargetEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
                if let Some(entity) = world.get_entity_by_id(event.entity_id) {
                    if event.reason == TargetReason::ForgotTarget {
                        world.remove_entity(entity.as_ref());
                    } else if let Some(living) = entity.get_living_entity() {
                        living.set_health(0.0);
                    }
                }
            })
        }
    }

    impl EventRwHandler<GenericGameEvent> for GazeObserver {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key.ends_with("entity_action") {
                    self.actions.fetch_add(1, Relaxed);
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gaze_stops_when_target_listener_invalidates_the_creaking()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let position = Vector3::new(8.5, 64.0, 8.5);
        let chunk = position.to_block_pos().chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let viewer = server
            .spawn_simulated_player(
                &world,
                "Notch",
                position.add_raw(0.0, 0.0, -4.0),
                GameMode::Survival,
            )
            .await?;
        viewer.player().get_entity().head_yaw.store(0.0);
        viewer.player().get_entity().pitch.store(0.0);
        let creaking =
            CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
        world.add_entity_silent(creaking.clone());
        creaking.mob_entity.with_brain(creaking.as_ref(), |brain| {
            brain.set(types::NEAREST_PLAYERS, vec![viewer.player().clone()]);
        });
        assert!(creaking.is_looking_at_me(viewer.player()));
        assert!(!creaking.is_active());
        assert!(creaking.can_move());

        let observer = Arc::new(GazeObserver::default());
        server
            .plugin_manager
            .register_blocking::<EntityTargetEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        creaking.update_gaze();
        let activation_actions = observer.actions.swap(0, Relaxed);

        let deactivating =
            CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
        world.add_entity_silent(deactivating.clone());
        deactivating.set_is_active(true);
        deactivating.set_can_move(false);
        deactivating
            .mob_entity
            .set_target(Some(viewer.player().clone()));
        assert!(deactivating.mob_entity.stored_target().is_some());
        deactivating.update_gaze();
        let deactivation_actions = observer.actions.load(Relaxed);
        server.shutdown().await;

        assert!(creaking.mob_entity.living_entity.is_dead_or_dying());
        assert!(deactivating.get_entity().is_removed());
        assert_eq!((activation_actions, deactivation_actions), (0, 0));
        assert!(!creaking.is_active());
        assert!(creaking.can_move());
        assert!(deactivating.is_active());
        assert!(!deactivating.can_move());
        Ok(())
    }
}
