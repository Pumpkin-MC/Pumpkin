use crate::entity::projectile::owner::ProjectileOwner;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::entity::item::ItemEntity;
use crate::entity::projectile::{
    ProjectileHit, get_hit_result_on_move_vector, hit_target_or_deflect_self,
};
use crate::plugin::player::fish::{PlayerFishEvent, PlayerFishState};
use crate::world::loot::{LootContextParameters, LootTableHandle, generate_loot_from_handle};
use crate::{
    entity::{Entity, EntityBase, living::LivingEntity, player::Player},
    server::Server,
};
use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::Taggable;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::Hand;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::clip::ClipBlock;
use rand::RngExt;

pub struct FishingBobberEntity {
    pub entity: Entity,
    pub owner: ProjectileOwner,
    pub hand: Hand,
    pub hooked_entity_id: AtomicI32,
    pub in_ground: AtomicBool,
    pub has_hit: AtomicBool,
    pub wait_countdown: AtomicI32,
    pub bite_countdown: AtomicI32,
    /// Set while a reel is resolving, so a listener cannot start a second reel.
    pub reeling: AtomicBool,
}

impl FishingBobberEntity {
    const WATER_INERTIA: f64 = 0.8;
    const AIR_INERTIA: f64 = 0.92;
    const GRAVITY: f64 = 0.03;
    const MAX_SPLIT_EXPERIENCE: u32 = 2477 * 16;

    pub fn new(entity: Entity, owner: &Player) -> Self {
        Self::new_with_rod(entity, owner, 0, Hand::Right)
    }

    pub fn new_with_rod(entity: Entity, owner: &Player, time_reduction: i32, hand: Hand) -> Self {
        let mut owner_pos = owner.living_entity.entity.pos.load();
        owner_pos.y += owner.living_entity.entity.get_eye_height() - 0.1;
        entity.set_pos(owner_pos);

        let wait_ticks = (rand::rng().random_range(100..=600) - time_reduction).max(0);

        Self {
            entity,
            owner: ProjectileOwner::new(Some(&owner.living_entity.entity)),
            hand,
            hooked_entity_id: AtomicI32::new(0),
            in_ground: AtomicBool::new(false),
            has_hit: AtomicBool::new(false),
            wait_countdown: AtomicI32::new(wait_ticks),
            bite_countdown: AtomicI32::new(0),
            reeling: AtomicBool::new(false),
        }
    }

    fn fire_fish_event(
        &self,
        player: Option<Arc<Player>>,
        caught_uuid: Option<uuid::Uuid>,
        caught_type: String,
        state: PlayerFishState,
        hand: Hand,
        exp_to_drop: i32,
    ) -> Option<PlayerFishEvent> {
        let player = player?;
        let world = self.entity.world.load();
        let server = world.server.upgrade()?;
        let event = PlayerFishEvent::new(
            player,
            caught_uuid,
            self.entity.entity_uuid,
            caught_type,
            state,
            hand,
            exp_to_drop,
        );
        Some(server.plugin_manager.fire_blocking(&server, event))
    }

    pub fn reel_in(&self, player: &Player, rod: &ItemStack, hand: Hand) -> Option<i32> {
        if self.reeling.swap(true, Ordering::AcqRel) {
            return None;
        }
        let result = self.reel_in_unguarded(player, rod, hand);
        self.reeling.store(false, Ordering::Release);
        result
    }

    fn reel_in_unguarded(&self, player: &Player, rod: &ItemStack, hand: Hand) -> Option<i32> {
        let world = self.entity.world.load();
        let player_arc = world.get_player_by_uuid(player.gameprofile.id);
        let hooked_id = self.hooked_entity_id.load(Ordering::Relaxed);
        let mut dmg = 0;

        if hooked_id != 0
            && let Some(hooked) = world.get_entity_by_id(hooked_id)
        {
            let hooked_entity = hooked.get_entity();
            if let Some(event) = self.fire_fish_event(
                player_arc,
                Some(hooked_entity.entity_uuid),
                hooked_entity.entity_type.resource_name.to_string(),
                PlayerFishState::CaughtEntity,
                hand,
                0,
            ) && event.cancelled
            {
                return None;
            }

            // A listener may have discarded the bobber or the hooked entity.
            if self.entity.is_removed() || hooked_entity.is_removed() {
                return Some(0);
            }

            let bobber_world = self.entity.world.load();
            let player_world = player.world();
            let hooked_world = hooked_entity.world.load();
            if !Arc::ptr_eq(&world, &bobber_world)
                || !Arc::ptr_eq(&bobber_world, &player_world)
                || !Arc::ptr_eq(&bobber_world, &hooked_world)
            {
                return Some(0);
            }

            let player_pos = player.get_entity().pos.load();
            let bobber_pos = self.entity.pos.load();
            let delta = player_pos - bobber_pos;
            let motion =
                delta
                    .multiply(0.1, 0.1, 0.1)
                    .add_raw(0.0, delta.length().sqrt() * 0.08, 0.0);
            hooked_entity.add_velocity(motion);
            world.send_entity_status(
                &self.entity,
                EntityStatus::FishingRodReelIn,
                ActorEventID::FishhookHookTime,
            );
            dmg = if hooked_entity.entity_type == &EntityType::ITEM {
                3
            } else {
                5
            };
        } else if self.bite_countdown.load(Ordering::Relaxed) > 0 {
            dmg = self.reel_in_caught_fish(player, player_arc, rod, hand)?;
        } else if self.in_ground.load(Ordering::Relaxed) {
            if let Some(event) = self.fire_fish_event(
                player_arc,
                None,
                String::new(),
                PlayerFishState::InGround,
                hand,
                0,
            ) && event.cancelled
            {
                return None;
            }
            dmg = 2;
        } else if self.entity.touching_water.load(Ordering::Relaxed) {
            if let Some(event) = self.fire_fish_event(
                player_arc,
                None,
                String::new(),
                PlayerFishState::FailedAttempt,
                hand,
                0,
            ) && event.cancelled
            {
                return None;
            }
        } else if let Some(event) = self.fire_fish_event(
            player_arc,
            None,
            String::new(),
            PlayerFishState::ReelIn,
            hand,
            0,
        ) && event.cancelled
        {
            return None;
        }

        // A listener may have discarded the bobber; that is cleanup, not a reel outcome.
        if self.entity.is_removed() {
            return Some(0);
        }

        if self.in_ground.load(Ordering::Relaxed) {
            dmg = dmg.max(2);
        }

        Some(dmg)
    }

    fn reel_in_caught_fish(
        &self,
        player: &Player,
        player_arc: Option<Arc<Player>>,
        rod: &ItemStack,
        hand: Hand,
    ) -> Option<i32> {
        let world = self.entity.world.load();
        let luck =
            crate::enchantment::helper::EnchantmentHelper::modify_fishing_luck_bonus(rod, 0.0)
                + player.living_entity.get_attribute_value(&Attributes::LUCK) as f32;
        let bobber_pos = self.entity.pos.load();
        let params = LootContextParameters {
            position: Some(bobber_pos),
            tool: Some(rod.clone()),
            this_entity: Some(self),
            world: Some(&world),
            luck,
            ..Default::default()
        };
        let handle = world
            .server
            .upgrade()
            .and_then(|s| {
                s.datapack_manager
                    .get_loot_table("minecraft:gameplay/fishing")
            })
            .unwrap_or(LootTableHandle::Static(
                &pumpkin_data::loot_table::GAMEPLAY_FISHING,
            ));
        let items = generate_loot_from_handle(&handle, 0, &params);

        let mut prepared_items = Vec::new();
        for item_stack in items {
            if item_stack.is_empty() {
                continue;
            }
            let item_entity = ItemEntity::new_with_velocity(
                Entity::new(world.clone(), bobber_pos, &EntityType::ITEM),
                item_stack.clone(),
                Vector3::default(),
                0,
            );
            prepared_items.push((item_stack, item_entity));
        }

        let (caught_uuid, caught_type) =
            prepared_items
                .first()
                .map_or((None, String::new()), |(item_stack, item_entity)| {
                    (
                        Some(item_entity.get_entity().entity_uuid),
                        item_stack.item.registry_key.to_string(),
                    )
                });

        let mut exp_to_drop = rand::rng().random_range(1..=6);
        if let Some(event) = self.fire_fish_event(
            player_arc,
            caught_uuid,
            caught_type,
            PlayerFishState::CaughtFish,
            hand,
            exp_to_drop,
        ) {
            if event.cancelled {
                return None;
            }
            exp_to_drop = event.exp_to_drop;
        }

        if self.entity.is_removed() {
            return Some(0);
        }

        let bobber_world = self.entity.world.load();
        let player_world = player.world();
        if !Arc::ptr_eq(&world, &bobber_world) || !Arc::ptr_eq(&bobber_world, &player_world) {
            return Some(0);
        }

        let player_pos = player.get_entity().pos.load();
        let delta = player_pos - bobber_pos;
        let vy = delta.y * 0.1 + delta.length().sqrt() * 0.08;
        let item_velocity = Vector3::new(delta.x * 0.1, vy, delta.z * 0.1);

        for (item_stack, item_entity) in prepared_items {
            item_entity.get_entity().velocity.store(item_velocity);
            if item_stack
                .item
                .has_tag(&pumpkin_data::tag::Item::MINECRAFT_FISHES)
            {
                player.increment_stat(
                    pumpkin_data::statistic::StatisticCategory::Custom,
                    pumpkin_data::statistic::CustomStatistic::FishCaught as i32,
                    1,
                );
            }
            player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::FishedItem {
                    item_id: format!("minecraft:{}", item_stack.item.registry_key),
                },
            );
            world.spawn_entity(Arc::new(item_entity));
        }

        Self::drop_catch_experience(&world, player_pos, exp_to_drop);
        Some(1)
    }

    fn drop_catch_experience(
        world: &Arc<crate::world::World>,
        player_pos: Vector3<f64>,
        exp_to_drop: i32,
    ) {
        if exp_to_drop <= 0 {
            return;
        }
        let xp_pos = player_pos.add_raw(0.0, 0.5, 0.5);
        let amount = exp_to_drop as u32;
        if amount <= Self::MAX_SPLIT_EXPERIENCE {
            ExperienceOrbEntity::spawn(world, xp_pos, amount);
        } else {
            ExperienceOrbEntity::spawn_single(world, xp_pos, amount);
        }
    }

    fn clear_owner_bobber(&self) {
        let world = self.entity.world.load();
        if let Some(owner) = self.owner.get_player(&world) {
            let _ = owner.fishing_bobber.compare_exchange(
                self.entity.entity_id,
                -1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }

    pub fn process_tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = self.get_entity();
        // The base tick updates fluid state and stores the last position before the move.
        entity.tick(caller, server);
        if entity.is_removed() {
            self.clear_owner_bobber();
            return;
        }
        let world = entity.world.load();
        self.owner.tick(entity);

        if self.in_ground.load(Ordering::Relaxed) {
            return;
        }

        let hooked_id = self.hooked_entity_id.load(Ordering::Relaxed);
        if hooked_id != 0 {
            if let Some(hooked) = world.get_entity_by_id(hooked_id) {
                if hooked.get_entity().removed.load(Ordering::Relaxed) {
                    self.hooked_entity_id.store(0, Ordering::Relaxed);
                } else {
                    let mut hooked_pos = hooked.get_entity().pos.load();
                    hooked_pos.y += hooked.get_entity().get_eye_height() * 0.8;
                    entity.set_pos(hooked_pos);
                    return;
                }
            } else {
                self.hooked_entity_id.store(0, Ordering::Relaxed);
            }
        }

        let mut velocity = entity.velocity.load();

        if entity.touching_water.load(Ordering::Relaxed) {
            velocity.y += 0.02; // Buoyancy

            let bite = self.bite_countdown.load(Ordering::Relaxed);
            if bite > 0 {
                self.bite_countdown.store(bite - 1, Ordering::Relaxed);
                if bite % 5 == 0 {
                    world.spawn_particle(
                        entity.pos.load(),
                        Vector3::new(0.1f32, 0.1f32, 0.1f32),
                        0.0,
                        5,
                        pumpkin_data::particle::Particle::Bubble,
                    );
                }
            } else {
                let wait = self.wait_countdown.load(Ordering::Relaxed);
                if wait > 0 {
                    self.wait_countdown.store(wait - 1, Ordering::Relaxed);
                } else if !self.start_bite(&world) {
                    // A Bite listener discarded the bobber.
                    return;
                }
            }
        } else {
            velocity.y -= Self::GRAVITY;
        }

        let inertia = if entity.touching_water.load(Ordering::Relaxed) {
            Self::WATER_INERTIA
        } else {
            Self::AIR_INERTIA
        };
        velocity = velocity.multiply(inertia, inertia, inertia);
        entity.velocity.store(velocity);

        // Hits are checked along the path first, then the move handles block collision.
        let hit = get_hit_result_on_move_vector(
            caller,
            |other| {
                (other.can_be_hit_by_projectile() && self.owner.can_hit(&world, other.get_entity()))
                    || (other.get_entity().is_alive()
                        && other.get_entity().entity_type == &EntityType::ITEM)
            },
            ClipBlock::Collider,
        );
        if let Some(hit) = hit {
            hit_target_or_deflect_self(caller, hit, server);
        }
        if self.hooked_entity_id.load(Ordering::Relaxed) != 0 {
            return;
        }

        entity.move_entity(caller, entity.velocity.load());
        if entity.on_ground.load(Ordering::Relaxed)
            || entity.horizontal_collision.load(Ordering::Relaxed)
        {
            self.in_ground.store(true, Ordering::Relaxed);
            entity.velocity.store(Vector3::new(0.0, 0.0, 0.0));
        }
    }

    /// Fires the Bite event and starts the bite. Returns false if a listener removed the bobber.
    fn start_bite(&self, world: &Arc<crate::world::World>) -> bool {
        self.wait_countdown
            .store(rand::random::<i32>().abs() % 600 + 100, Ordering::Relaxed);

        let event = self.fire_fish_event(
            self.owner.get_player(world),
            None,
            String::new(),
            PlayerFishState::Bite,
            self.hand,
            0,
        );
        if self.entity.is_removed() {
            return false;
        }
        // A cancelled bite keeps waiting for the next one.
        if event.is_none_or(|event| !event.cancelled) {
            self.bite_countdown.store(40, Ordering::Relaxed);
            world.play_sound(
                Sound::EntityFishingBobberSplash,
                SoundCategory::Neutral,
                &self.entity.pos.load(),
            );
        }
        true
    }

    fn set_hooked_entity(&self, hooked: &Entity) {
        self.hooked_entity_id
            .store(hooked.entity_id, Ordering::Relaxed);
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::fishing_bobber::HOOKED_ENTITY,
            hooked.entity_id + 1,
        );
    }
}

impl EntityBase for FishingBobberEntity {
    fn should_bounce_on_world_border(&self) -> bool {
        true
    }

    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.owner)
    }

    fn entity_bedrock_spawn_metadata(
        &self,
    ) -> Option<pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList> {
        let mut meta =
            pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList::new();
        meta.set(
            pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::OWNER,
            pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Int64(i64::from(
                self.owner
                    .get(&self.entity.world.load())
                    .map_or(0, |owner| owner.get_entity().entity_id),
            )),
        );
        Some(meta)
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn can_use_portal(&self) -> bool {
        false
    }

    fn on_remove(&self, _reason: crate::entity::RemovalReason) {
        self.clear_owner_bobber();
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
    fn on_hit(&self, hit: ProjectileHit) {
        self.has_hit.store(true, Ordering::Relaxed);
        match hit {
            ProjectileHit::Entity { entity, .. } => self.set_hooked_entity(entity.get_entity()),
            ProjectileHit::Block { hit_pos, .. } => {
                let entity = &self.entity;
                let distance = (hit_pos - entity.pos.load()).length();
                let velocity = entity.velocity.load().normalize() * distance;
                entity.velocity.store(velocity);
            }
        }
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        self.process_tick(caller, server);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::{java_sound_recipient, server};
    use crate::plugin::{BoxFuture, EventRwHandler, api::events::EventPriority};
    use pumpkin_data::Block;
    use pumpkin_data::item::Item;
    use pumpkin_util::math::vector2::Vector2;
    use std::sync::Mutex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct MovePlayerOnCatch {
        target_pos: Vector3<f64>,
        seen_uuid: Mutex<Option<uuid::Uuid>>,
    }

    impl EventRwHandler<PlayerFishEvent> for MovePlayerOnCatch {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerFishEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.state == PlayerFishState::CaughtFish {
                    *self
                        .seen_uuid
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = event.caught_uuid;
                    // Outside the vanilla 1..=6 roll, so the test sees the event value.
                    event.exp_to_drop = 10;
                    event.player.get_entity().set_pos(self.target_pos);
                }
            })
        }
    }

    #[tokio::test]
    async fn tick_updates_water_state_buoyancy_and_wait_countdown() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let chunk = pumpkin_world::chunk::ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(0, 64, 0, Block::WATER.default_state.id);
        world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);

        let bobber = FishingBobberEntity {
            entity: Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.2, 0.5),
                &EntityType::FISHING_BOBBER,
            ),
            owner: ProjectileOwner::new(None),
            hand: Hand::Right,
            hooked_entity_id: AtomicI32::new(0),
            in_ground: AtomicBool::new(false),
            has_hit: AtomicBool::new(false),
            wait_countdown: AtomicI32::new(10),
            bite_countdown: AtomicI32::new(0),
            reeling: AtomicBool::new(false),
        };

        bobber.tick(&bobber, &server);

        assert!(bobber.entity.touching_water.load(Ordering::Relaxed));
        assert!(bobber.entity.velocity.load().y > 0.0);
        assert_eq!(bobber.wait_countdown.load(Ordering::Relaxed), 9);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn caught_fish_reloads_player_pos_and_preserves_item_uuid() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let (player, _peer) = java_sound_recipient(&server, &world, "fisher")?;
        player.get_entity().set_pos(Vector3::new(0.0, 64.0, 0.0));

        let bobber_pos = Vector3::new(10.0, 64.0, 0.0);
        let moved_pos = Vector3::new(30.0, 74.0, 20.0);
        let listener = Arc::new(MovePlayerOnCatch {
            target_pos: moved_pos,
            seen_uuid: Mutex::new(None),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);

        let bobber = FishingBobberEntity {
            entity: Entity::new(world.clone(), bobber_pos, &EntityType::FISHING_BOBBER),
            owner: ProjectileOwner::new(Some(player.get_entity())),
            hand: Hand::Right,
            hooked_entity_id: AtomicI32::new(0),
            in_ground: AtomicBool::new(false),
            has_hit: AtomicBool::new(false),
            wait_countdown: AtomicI32::new(0),
            bite_countdown: AtomicI32::new(20),
            reeling: AtomicBool::new(false),
        };

        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        assert_eq!(bobber.reel_in(&player, &rod, Hand::Right), Some(1));

        let seen_uuid = *listener
            .seen_uuid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entities = world.entities.load();
        let item = entities
            .iter()
            .find(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
            .ok_or("expected caught item entity")?;
        let orb = entities
            .iter()
            .find(|entity| entity.get_entity().entity_type == &EntityType::EXPERIENCE_ORB)
            .ok_or("expected fishing experience orb")?;

        assert_eq!(Some(item.get_entity().entity_uuid), seen_uuid);
        let expected_vel = Vector3::new(2.0, 1.0 + 30.0f64.sqrt() * 0.08, 2.0);
        let actual_vel = item.get_entity().velocity.load();
        assert!((actual_vel.x - expected_vel.x).abs() < 1e-9);
        assert!((actual_vel.y - expected_vel.y).abs() < 1e-9);
        assert!((actual_vel.z - expected_vel.z).abs() < 1e-9);
        assert_eq!(
            orb.get_entity().pos.load(),
            moved_pos.add_raw(0.0, 0.5, 0.5)
        );
        let total_xp: u32 = entities
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ExperienceOrbEntity>())
            .map(ExperienceOrbEntity::experience_amount)
            .sum();
        assert_eq!(total_xp, 10);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn removed_bobber_tick_clears_matching_owner_bobber_only() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load()[0].clone();
        let (player, _peer) = java_sound_recipient(&server, &world, "void_fisher")?;
        let void_y = f64::from(world.dimension.min_y) - 65.0;

        let bobber = Arc::new(FishingBobberEntity {
            entity: Entity::new(
                world.clone(),
                Vector3::new(0.5, void_y, 0.5),
                &EntityType::FISHING_BOBBER,
            ),
            owner: ProjectileOwner::new(Some(player.get_entity())),
            hand: Hand::Right,
            hooked_entity_id: AtomicI32::new(0),
            in_ground: AtomicBool::new(false),
            has_hit: AtomicBool::new(false),
            wait_countdown: AtomicI32::new(10),
            bite_countdown: AtomicI32::new(0),
            reeling: AtomicBool::new(false),
        });
        assert!(world.spawn_entity(bobber.clone()));
        player
            .fishing_bobber
            .store(bobber.entity.entity_id, Ordering::Relaxed);

        bobber.tick(bobber.as_ref(), &server);

        assert!(bobber.entity.is_removed());
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);

        let stale_bobber = Arc::new(FishingBobberEntity {
            entity: Entity::new(
                world.clone(),
                Vector3::new(0.5, void_y, 0.5),
                &EntityType::FISHING_BOBBER,
            ),
            owner: ProjectileOwner::new(Some(player.get_entity())),
            hand: Hand::Right,
            hooked_entity_id: AtomicI32::new(0),
            in_ground: AtomicBool::new(false),
            has_hit: AtomicBool::new(false),
            wait_countdown: AtomicI32::new(10),
            bite_countdown: AtomicI32::new(0),
            reeling: AtomicBool::new(false),
        });
        assert!(world.spawn_entity(stale_bobber.clone()));
        let active_bobber_id = stale_bobber.entity.entity_id + 100;
        player
            .fishing_bobber
            .store(active_bobber_id, Ordering::Relaxed);

        stale_bobber.tick(stale_bobber.as_ref(), &server);

        assert!(stale_bobber.entity.is_removed());
        assert_eq!(
            player.fishing_bobber.load(Ordering::Relaxed),
            active_bobber_id
        );

        world.level.shutdown().await;
        Ok(())
    }
}
