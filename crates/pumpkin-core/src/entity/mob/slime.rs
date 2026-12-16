use crate::plugin::api::events::entity::{AttributeCause, AttributeMobCause};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::EntityType;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{Taggable, WorldgenBiome};
use pumpkin_util::Difficulty;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::RandomImpl;
use rand::RngExt;

use crate::entity::custom_sound::CustomSound;
use crate::entity::{
    Entity, EntityBase,
    mob::{
        Mob, MobEntity,
        cube_mob::{self, CubeMob, CubeMobData},
        spawn::{EntitySpawnReason, SpawnGroupData, SpawnRuleLevel},
    },
};
use crate::world::World;

const PASSENGER_SINK_PER_SIZE: f64 = 0.015_625;

pub struct SlimeEntity {
    entity: Arc<MobEntity>,
    cube: CubeMobData,
}

impl SlimeEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let slime = Arc::new(Self::without_goals(entity));
        cube_mob::register_hostile_cube_goals(&slime);
        slime
    }

    /// The shared state of slimes and magma cubes, for the owner to register its own goals.
    pub(super) fn without_goals(entity: Entity) -> Self {
        let slime = Self {
            entity: Arc::new(MobEntity::new(entity)),
            cube: CubeMobData::default(),
        };
        slime.get_entity().data.store(1, Ordering::Relaxed);
        slime
    }

    pub fn set_size(&self, size: i32, update_health: bool) {
        let actual_size = cube_mob::set_cube_mob_size(self, size, update_health);
        self.entity.living_entity.set_attribute_base(
            &Attributes::ATTACK_DAMAGE,
            f64::from(actual_size),
            AttributeCause::Mob(AttributeMobCause::Behavior),
        );
    }

    pub fn check_slime_spawn_rules(
        entity_type: &'static EntityType,
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
        reason: EntitySpawnReason,
    ) -> bool {
        if world.world().level_info.load().difficulty == Difficulty::Peaceful {
            return false;
        }
        if reason.is_spawner() {
            return MobEntity::check_mob_spawn_rules(entity_type, world, pos, reason);
        }

        let mut rng = rand::rng();
        if world
            .get_biome(pos)
            .has_tag(&WorldgenBiome::MINECRAFT_ALLOWS_SURFACE_SLIME_SPAWNS)
            && pos.0.y > 50
            && pos.0.y < 70
        {
            let surface_slime_spawn_chance = world.world().surface_slime_spawn_chance(pos);
            if rng.random::<f32>() < surface_slime_spawn_chance
                && world.get_max_local_raw_brightness(pos) <= rng.random_range(0..8)
            {
                return MobEntity::check_mob_spawn_rules(entity_type, world, pos, reason);
            }
        }

        let chunk_pos = pos.chunk_position();
        let world_seed = world.world().level.seed.0;
        let slime_seed = pumpkin_util::random::seed_slime_chunk(
            chunk_pos.x,
            chunk_pos.y,
            world_seed,
            987_234_911,
        );
        let mut slime_rand = pumpkin_util::random::legacy_rand::LegacyRand::from_seed(slime_seed);

        if rng.random_range(0..10) == 0 && slime_rand.next_bounded_i32(10) == 0 && pos.0.y < 40 {
            return MobEntity::check_mob_spawn_rules(entity_type, world, pos, reason);
        }

        false
    }
}

impl CubeMob for SlimeEntity {
    fn cube_data(&self) -> &CubeMobData {
        &self.cube
    }

    fn get_jump_sound(&self) -> Sound {
        if self.is_tiny() {
            Sound::EntitySlimeJumpSmall
        } else {
            Sound::EntitySlimeJump
        }
    }

    fn get_squish_sound(&self) -> Sound {
        if self.is_tiny() {
            Sound::EntitySlimeSquishSmall
        } else {
            Sound::EntitySlimeSquish
        }
    }

    fn set_size(&self, size: i32, update_health: bool) {
        self.set_size(size, update_health);
    }
}

impl CustomSound for SlimeEntity {
    fn death_sound(&self) -> Option<Sound> {
        Some(if self.is_tiny() {
            Sound::EntitySlimeDeathSmall
        } else {
            Sound::EntitySlimeDeath
        })
    }
    fn hurt_sound(&self) -> Option<Sound> {
        Some(if self.is_tiny() {
            Sound::EntitySlimeHurtSmall
        } else {
            Sound::EntitySlimeHurt
        })
    }
    fn sound_volume(&self) -> f32 {
        self.get_sound_volume()
    }
}

impl Mob for SlimeEntity {
    fn is_monster_class(&self) -> bool {
        false
    }

    fn xp_reward(&self) -> u32 {
        u32::try_from(self.get_size()).unwrap_or(0)
    }

    fn as_custom_sound(&self) -> Option<&dyn crate::entity::custom_sound::CustomSound> {
        Some(self)
    }

    fn as_cube_mob(&self) -> Option<&dyn CubeMob> {
        Some(self)
    }

    fn get_max_look_pitch_change(&self) -> f32 {
        0.0
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.entity
    }

    fn mob_passenger_attachment_point(
        &self,
        _passenger: &dyn EntityBase,
        _index: usize,
    ) -> Option<Vector3<f64>> {
        let living = &self.entity.living_entity;
        let scale = living.get_attribute_value(&Attributes::SCALE);
        Some(Vector3::new(
            0.0,
            f64::from(living.entity.height())
                - PASSENGER_SINK_PER_SIZE * f64::from(self.get_size()) * scale,
            0.0,
        ))
    }

    fn mob_metadata(&self) -> Option<crate::entity::mob::MobMetadata> {
        Some(crate::entity::mob::MobMetadata::new().slime_size(self.get_size()))
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        cube_mob::finalize_hostile_cube_spawn(self, world, group_data)
    }

    fn mob_receives_player_touch(&self) -> bool {
        true
    }

    fn mob_player_collision(&self, player: &Arc<crate::entity::player::Player>) {
        cube_mob::player_touch(self, player.as_ref());
    }

    fn mob_push(&self, entity: &dyn EntityBase) {
        cube_mob::push(self, entity);
    }

    fn post_tick(&self) {
        cube_mob::tick_cube_mob(self);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use pumpkin_nbt::compound::NbtCompound;

    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, entity::entity_dismount::EntityDismountEvent},
    };
    use crate::server::Server;

    struct CancelDismount(AtomicUsize);

    impl EventRwHandler<EntityDismountEvent> for CancelDismount {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityDismountEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::Relaxed);
                event.cancelled = true;
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn split_attempts_dismount_once() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let listener = Arc::new(CancelDismount(AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking::<EntityDismountEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        let pos = Vector3::new(0.0, 64.0, 0.0);
        let slime = SlimeEntity::new(Entity::new(world.clone(), pos, &EntityType::SLIME));
        let rider = SlimeEntity::new(Entity::new(world.clone(), pos, &EntityType::SLIME));
        slime.set_size(4, true);
        world.add_entity_silent(slime.clone());
        slime
            .get_entity()
            .add_passenger_silently(slime.clone(), rider);
        slime.entity.living_entity.set_health(0.0);
        world.remove_entity(slime.as_ref());
        let children = world
            .entities
            .load()
            .iter()
            .filter(|child| child.get_entity().entity_type == &EntityType::SLIME)
            .count();
        server.shutdown().await;
        assert!((2..=4).contains(&children));
        assert_eq!(listener.0.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[tokio::test]
    async fn zero_speed_requests_are_consumed_as_movement_operations()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let slime = SlimeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::SLIME,
        ));
        let living = &slime.entity.living_entity;
        living.entity.on_ground.store(true, Ordering::Relaxed);
        slime.cube.jump_delay.store(10, Ordering::Relaxed);
        slime.entity.set_speed(0.5);
        let (speed, delay, pending) = {
            let mut control = slime
                .entity
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            control.set_wanted_position(0.0, 64.0, 8.0, 0.0);
            control.tick(&*slime);
            (
                living.get_speed(),
                slime.cube.jump_delay.load(Ordering::Relaxed),
                control.has_wanted(),
            )
        };
        slime.entity.set_speed(0.5);
        let waiting_speed = {
            let mut control = slime
                .entity
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            control.tick(&*slime);
            living.get_speed()
        };
        world.level.shutdown().await;
        assert_eq!((speed, delay, pending), (0.0, 9, false));
        assert_eq!(waiting_speed, 0.5);
        assert_eq!(living.movement_input.load().z, 0.0);
        Ok(())
    }

    #[tokio::test]
    async fn size_is_loaded_before_the_health() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let slime = SlimeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::SLIME,
        ));
        let mut nbt = NbtCompound::new();
        nbt.put_byte("Size", 3);
        let health = &slime.entity.living_entity.health;
        slime.read_nbt_non_mut(&nbt);
        let default_health = health.load();
        nbt.put_float("Health", 10.0);
        slime.read_nbt_non_mut(&nbt);
        world.level.shutdown().await;
        assert_eq!(slime.get_size(), 4);
        assert_eq!((default_health, health.load()), (16.0, 10.0));
        Ok(())
    }
}
