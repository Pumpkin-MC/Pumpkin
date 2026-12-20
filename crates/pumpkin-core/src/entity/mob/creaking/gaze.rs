use std::sync::{Arc, atomic::Ordering::Relaxed};

use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{data_component_impl::EquipmentSlot, game_event::GameEvent, sound::Sound};
use pumpkin_util::math::{cos, sin, vector3::Vector3};
use pumpkin_world::clip::{ClipBlock, ClipContext, ClipFluid};

use super::{CreakingEntity, ai};
use crate::{
    entity::{
        EntityBase,
        mob::{BrainCallbackResult, Mob},
        player::Player,
    },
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

    fn potential_targets(&self) -> impl Iterator<Item = Arc<Player>> {
        ai::nearest_players(self).into_iter().filter(|player| {
            self.can_attack(player.as_ref()) && !self.considers_entity_as_ally(player.as_ref())
        })
    }

    fn is_watching(&self, player: &Player, active: bool) -> bool {
        let eligible = if active {
            !Self::is_player_disguised(player)
        } else {
            self.get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&player.get_entity().pos.load())
                < ACTIVATION_DISTANCE_SQUARED
        };
        eligible && self.is_looking_at_me(player)
    }

    fn check_can_move(&self, world: &World) -> (bool, Option<i32>) {
        let active = self.is_active();
        let mut has_potential_target = false;
        for player in self.potential_targets() {
            has_potential_target = true;
            if !self.is_watching(&player, active) {
                continue;
            }
            if active {
                return (false, None);
            }
            let viewer_id = player.get_entity().entity_id;
            let result = self.mob_entity.change_brain_target(
                self,
                Some(player),
                TargetReason::ClosestPlayer,
            );
            if !self.is_live_in_world(world) {
                return (self.can_move(), None);
            }
            if result != BrainCallbackResult::Interrupted && self.mob_entity.get_target().is_some()
            {
                let activated =
                    self.update_active_state(world, true, Sound::EntityCreakingActivate);
                return (!activated, Some(viewer_id));
            }
        }

        if !has_potential_target && active {
            let result =
                self.mob_entity
                    .change_brain_target(self, None, TargetReason::ForgotTarget);
            if result != BrainCallbackResult::Interrupted
                && self.is_live_in_world(world)
                && self.mob_entity.stored_target().is_none()
            {
                self.update_active_state(world, false, Sound::EntityCreakingDeactivate);
            }
        }
        (true, None)
    }

    fn update_active_state(&self, world: &World, active: bool, sound: Sound) -> bool {
        let still_valid = || {
            self.is_live_in_world(world)
                && if active {
                    self.mob_entity.get_target().is_some()
                } else {
                    self.mob_entity.stored_target().is_none()
                }
        };
        self.emit_entity_action();
        if !still_valid() {
            return false;
        }
        self.bedrock_sound(if active { "activate" } else { "deactivate" });
        self.make_sound(sound);
        if !still_valid() {
            return false;
        }
        self.set_is_active(active);
        true
    }

    pub(super) fn update_gaze(&self) {
        let world = self.get_entity().world.load_full();
        let (now_can_move, activating_player) = self.check_can_move(&world);
        if now_can_move == self.can_move() || !self.is_live_in_world(&world) {
            return;
        }
        // Only the initiating gaze can ignore a disguise on the activation tick.
        let still_valid = || {
            if !self.is_live_in_world(&world) {
                return false;
            }
            let watched = self.is_active()
                && self.potential_targets().any(|player| {
                    self.is_watching(&player, true)
                        || (Some(player.get_entity().entity_id) == activating_player
                            && self.is_watching(&player, false))
                });
            watched != now_can_move
        };
        self.emit_entity_action();
        if !still_valid() {
            return;
        }
        self.bedrock_sound(if now_can_move { "unfreeze" } else { "freeze" });
        if !still_valid() {
            return;
        }
        if now_can_move {
            self.make_sound(Sound::EntityCreakingUnfreeze);
        } else {
            self.mob_entity.stop_in_place();
            self.make_sound(Sound::EntityCreakingFreeze);
        }
        if still_valid() {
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
        turn_away: Option<Arc<Player>>,
        redirect: Option<(i32, Arc<dyn EntityBase>)>,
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
                    if let Some((id, target)) = &self.redirect
                        && *id == event.entity_id
                        && event.reason == TargetReason::ClosestPlayer
                        && let Some(mob) = entity.get_mob()
                    {
                        mob.get_mob_entity().set_target(Some(target.clone()));
                    } else if event.reason == TargetReason::ForgotTarget {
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
                    if let Some(viewer) = &self.turn_away {
                        viewer.get_entity().head_yaw.store(180.0);
                    }
                }
            })
        }
    }

    #[tokio::test]
    async fn creaking_counts_bright_light_once_per_tick() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunk = ChunkData::empty_sync(0, 0);
        let position = Vector3::new(8.5, 64.0, 8.5);
        chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .block_light =
            vec![pumpkin_world::chunk::format::LightContainer::Empty(15); chunk.section.count]
                .into_boxed_slice();
        world
            .level
            .loaded_chunks
            .insert(position.to_block_pos().chunk_position(), chunk);
        let creaking =
            CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
        creaking.tick(creaking.as_ref(), &server);
        assert_eq!(
            creaking
                .mob_entity
                .living_entity
                .no_action_time
                .load(Relaxed),
            3
        );
        server.shutdown().await;
        Ok(())
    }

    fn assert_turning_away_prevents_freeze(
        server: &Server,
        viewer: Arc<Player>,
        moving: &CreakingEntity,
    ) {
        moving.set_is_active(true);
        let turn = Arc::new(GazeObserver {
            turn_away: Some(viewer),
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(turn.clone(), EventPriority::Normal, None);
        moving.update_gaze();
        assert_eq!(turn.actions.load(Relaxed), 1);
        assert!(moving.can_move());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn creaking_sensor_changes_pose_for_late_bedrock_observers()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_protocol::bedrock::{
            packets::client::set_actor_data::CreakingState, types::PropertySyncData,
        };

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
        let pose = |expected| {
            assert_eq!(
                creaking.mob_bedrock_properties().int_entries_list,
                PropertySyncData::creaking(0, expected).int_entries_list
            );
        };
        pose(CreakingState::Neutral);
        // Allow one full sensor interval, including its randomized initial delay.
        for _ in 0..=20 {
            creaking.custom_server_ai_step(creaking.as_ref());
            if !ai::nearest_players(&creaking).is_empty() {
                break;
            }
        }
        assert!(!ai::nearest_players(&creaking).is_empty());
        for (yaw, expected) in [
            (0.0, CreakingState::HostileObserved),
            (180.0, CreakingState::HostileUnobserved),
            (0.0, CreakingState::HostileObserved),
        ] {
            viewer.player().get_entity().head_yaw.store(yaw);
            creaking.before_mob_ai_step();
            assert!(creaking.is_active());
            assert_eq!(creaking.can_move(), yaw == 180.0);
            pose(expected);
        }
        creaking.set_tearing_down();
        pose(CreakingState::Twitching);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn distant_watcher_keeps_creaking_frozen_after_activation()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let position = Vector3::new(8.5, 64.0, 14.5);
        world.level.loaded_chunks.insert(
            position.to_block_pos().chunk_position(),
            ChunkData::empty_sync(0, 0),
        );
        let near = server
            .spawn_simulated_player(
                &world,
                "Near",
                position.add_raw(0.0, 0.0, -4.0),
                GameMode::Survival,
            )
            .await?;
        let far = server
            .spawn_simulated_player(
                &world,
                "Far",
                position.add_raw(0.0, 0.0, -13.0),
                GameMode::Survival,
            )
            .await?;
        for viewer in [near.player(), far.player()] {
            viewer.get_entity().head_yaw.store(0.0);
            viewer.get_entity().pitch.store(0.0);
        }
        let creaking =
            CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
        world.add_entity_silent(creaking.clone());
        creaking.mob_entity.with_brain(creaking.as_ref(), |brain| {
            brain.set(types::NEAREST_PLAYERS, vec![far.player().clone()]);
        });
        creaking.update_gaze();
        assert!(!creaking.is_active());
        let observer = Arc::new(GazeObserver {
            turn_away: Some(near.player().clone()),
            ..Default::default()
        });
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        creaking.mob_entity.with_brain(creaking.as_ref(), |brain| {
            brain.set(
                types::NEAREST_PLAYERS,
                vec![near.player().clone(), far.player().clone()],
            );
        });
        creaking.update_gaze();
        assert_eq!(observer.actions.load(Relaxed), 2);
        assert!(creaking.is_active());
        assert!(!creaking.can_move());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gaze_rechecks_the_creaking_and_target_after_listeners()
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
        let watching = || {
            let creaking =
                CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
            world.add_entity_silent(creaking.clone());
            creaking.mob_entity.with_brain(creaking.as_ref(), |brain| {
                brain.set(types::NEAREST_PLAYERS, vec![viewer.player().clone()]);
            });
            creaking
        };
        let creaking = watching();
        assert!(creaking.is_looking_at_me(viewer.player()));
        assert!(!creaking.is_active());
        assert!(creaking.can_move());

        let redirected = watching();
        let cow = crate::entity::passive::cow::CowEntity::new(Entity::new(
            world.clone(),
            position.add_raw(3.0, 0.0, 0.0),
            &EntityType::COW,
        ));
        world.add_entity_silent(cow.clone());
        let observer = Arc::new(GazeObserver {
            redirect: Some((redirected.get_entity().entity_id, cow.clone())),
            ..Default::default()
        });
        let plugins = &server.plugin_manager;
        plugins.register_blocking::<EntityTargetEvent, _>(
            observer.clone(),
            EventPriority::Normal,
            None,
        );
        plugins.register_blocking::<GenericGameEvent, _>(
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
        deactivating.tick(deactivating.as_ref(), &server);
        assert_eq!(
            deactivating
                .mob_entity
                .living_entity
                .no_action_time
                .load(Relaxed),
            0
        );
        let deactivation_actions = observer.actions.load(Relaxed);

        // Re-selecting even the same handle supersedes the pending player target.
        redirected.mob_entity.set_target(Some(cow.clone()));
        redirected.update_gaze();
        assert!(redirected.is_active());
        assert!(!redirected.can_move());
        redirected.set_can_move(true);
        ai::tick(&redirected);
        ai::tick(&redirected);
        assert_eq!(
            redirected
                .mob_entity
                .get_target()
                .map(|target| target.get_entity().entity_id),
            Some(cow.get_entity().entity_id),
        );
        assert_turning_away_prevents_freeze(&server, viewer.player().clone(), &watching());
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
