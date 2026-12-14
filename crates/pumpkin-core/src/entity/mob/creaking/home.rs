use std::sync::{Arc, PoisonError};

use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::{chunk_system::ChunkLoading, level::Level};

use super::CreakingEntity;
use crate::{
    block::entities::creaking_heart::CreakingHeartBlockEntity,
    entity::EntityBase,
    world::{BlockEntityLookup, World},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HeartHome {
    Current(BlockPos),
    Legacy(BlockPos),
}

impl HeartHome {
    pub(super) const fn pos(self) -> BlockPos {
        match self {
            Self::Current(pos) | Self::Legacy(pos) => pos,
        }
    }
}

pub(super) struct HeartChunkTicket {
    level: Arc<Level>,
    chunk: Vector2<i32>,
}

impl HeartChunkTicket {
    fn new(level: Arc<Level>, chunk: Vector2<i32>) -> Self {
        let mut loading = level
            .chunk_loading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loading.add_ticket(chunk, ChunkLoading::FULL_CHUNK_LEVEL);
        loading.send_change();
        drop(loading);
        Self { level, chunk }
    }
}

impl Drop for HeartChunkTicket {
    fn drop(&mut self) {
        let mut loading = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loading.remove_ticket(self.chunk, ChunkLoading::FULL_CHUNK_LEVEL);
        loading.send_change();
    }
}

impl CreakingEntity {
    pub(crate) fn release_home_ticket(&self) {
        self.home_chunk_ticket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    fn request_home_chunk(&self, world: &World, home: BlockPos) {
        let chunk = home.chunk_position();
        let mut ticket = self
            .home_chunk_ticket
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.get_entity().is_removed() || self.get_home_pos() != Some(home) {
            return;
        }
        if ticket
            .as_ref()
            .is_none_or(|ticket| ticket.chunk != chunk || !Arc::ptr_eq(&ticket.level, &world.level))
        {
            *ticket = Some(HeartChunkTicket::new(world.level.clone(), chunk));
        }
    }

    pub(super) fn check_home(&self) -> bool {
        let Some(link) = self.home_pos.load() else {
            return true;
        };
        let home = link.pos();
        let living = &self.mob_entity.living_entity;
        if living.is_dead_or_dying() {
            self.release_home_ticket();
            return true;
        }
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let BlockEntityLookup::Loaded(block_entity) = world.get_block_entity_if_chunk_loaded(&home)
        else {
            self.request_home_chunk(&world, home);
            return false;
        };
        // Keep the loaded home through adoption and feedback, then let it unload
        // even if the protector moves there and stops ticking.
        let _ticket = {
            let mut ticket = self
                .home_chunk_ticket
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if self.home_pos.load() != Some(link) {
                return false;
            }
            ticket.take()
        };
        let legacy = matches!(link, HeartHome::Legacy(_));
        let heart = block_entity
            .as_deref()
            .and_then(|block_entity| {
                block_entity
                    .as_any()
                    .downcast_ref::<CreakingHeartBlockEntity>()
            })
            .filter(|heart| {
                heart.is_protector(entity.entity_uuid)
                    || legacy && heart.try_adopt_legacy_protector(&world, self)
            });
        let Some(heart) = heart else {
            living.set_health(0.0);
            self.pending_home_feedback.store(None);
            return true;
        };
        if legacy {
            let _ = self
                .home_pos
                .compare_exchange(Some(link), Some(HeartHome::Current(home)));
        }
        if let Some((pending_home, hit_by_player)) = self.pending_home_feedback.load()
            && pending_home == home
            && self
                .pending_home_feedback
                .compare_exchange(Some((pending_home, hit_by_player)), None)
                .is_ok()
        {
            self.play_heart_feedback(&world, heart, hit_by_player);
        }
        !entity.is_removed()
    }

    pub(super) fn linked_heart<'a>(
        &self,
        block_entity: &'a dyn crate::block::entities::BlockEntity,
    ) -> Option<&'a CreakingHeartBlockEntity> {
        block_entity
            .as_any()
            .downcast_ref::<CreakingHeartBlockEntity>()
            .filter(|heart| heart.is_protector(self.get_entity().entity_uuid))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering::Relaxed;

    use pumpkin_data::{
        Block,
        block_properties::{CreakingHeartLikeProperties, CreakingHeartState},
        entity::EntityType,
    };
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    use super::*;
    use crate::{
        block::entities::BlockEntity,
        entity::{
            Entity,
            ai::{brain::memory::codec::block_pos_from_tag, test_support::world},
            mob::Mob,
            passive::iron_golem::IronGolemEntity,
        },
    };

    #[tokio::test]
    async fn mounted_creaking_keeps_its_home_navigation_after_dismount()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::pathfinder::node::PathType, mob::MobEntity};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let mount = IronGolemEntity::new(Entity::new(world.clone(), pos, &EntityType::IRON_GOLEM));
        let rider = CreakingEntity::new(Entity::new(world.clone(), pos, &EntityType::CREAKING));
        mount
            .get_entity()
            .add_passenger_silently(mount.clone(), rider.clone());
        assert!(rider.mob_entity.steered().vehicle().is_some());

        let mut nbt = NbtCompound::new();
        nbt.put("home_pos", NbtTag::IntArray(vec![-24, 64, 8]));
        rider.mob_read_nbt(&nbt);
        assert!(rider.get_entity().stop_riding());

        let navigation = |mob: &MobEntity| {
            let steered = mob.steered();
            let mut navigator = steered.navigator();
            (
                navigator.get_path_type(&mob.living_entity, BlockPos::new(9, 64, 8)),
                navigator.get_pathfinding_malus(PathType::Lava),
            )
        };
        assert_eq!(navigation(&mount.mob_entity), (PathType::Open, -1.0));
        assert_eq!(navigation(&rider.mob_entity), (PathType::Blocked, 8.0));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn out_of_bounds_homes_lose_protection_without_requesting_chunks()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let mut legacy = NbtCompound::new();
        legacy.put_int("x", i32::MIN);
        legacy.put_int("y", 64);
        legacy.put_int("z", 0);
        for home in [
            NbtTag::Compound(legacy),
            NbtTag::IntArray(vec![0, i32::MAX, 0]),
        ] {
            let creaking = CreakingEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::CREAKING,
            ));
            let mut nbt = NbtCompound::new();
            nbt.put("home_pos", home);
            creaking.mob_read_nbt(&nbt);
            assert!(creaking.is_heart_bound());
            assert!(creaking.prepare_mob_tick());
            assert!(creaking.mob_entity.living_entity.is_dead_or_dying());
            assert!(
                creaking
                    .home_chunk_ticket
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_none()
            );
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn protector_replays_an_unloaded_home_hit_during_its_next_eligible_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let creaking = CreakingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::CREAKING,
        ));
        let home = BlockPos::new(32, 64, 0);
        let chunk_pos = home.chunk_position();
        creaking.set_transient(home);
        assert!(!world.level.is_chunk_loaded(&chunk_pos));
        let attacker = IronGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.5),
            &EntityType::IRON_GOLEM,
        ));
        assert!(attacker.do_hurt_target(creaking.as_ref()));
        assert!(creaking.pending_home_feedback.load().is_some());
        assert!(
            creaking
                .home_chunk_ticket
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        );
        let ambient = &creaking.mob_entity.ambient_sound_time;
        assert_eq!(ambient.load(Relaxed), 0);
        assert!(!creaking.prepare_mob_tick());
        assert!(
            world
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .ticket
                .get(&chunk_pos)
                .is_some_and(|levels| levels.contains(&ChunkLoading::FULL_CHUNK_LEVEL)),
            "waiting for the heart must request the full home chunk"
        );
        assert!(creaking.mob_entity.living_entity.is_alive());
        assert!(creaking.pending_home_feedback.load().is_some());

        let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
        world.level.loaded_chunks.insert(chunk_pos, chunk);
        world.set_block_state(
            &home,
            Block::CREAKING_HEART.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let mut nbt = NbtCompound::new();
        nbt.put_uuid("creaking", creaking.get_entity().entity_uuid);
        world.add_block_entity(Arc::new(CreakingHeartBlockEntity::from_nbt(&nbt, home)));
        assert!(creaking.prepare_mob_tick());
        assert!(creaking.pending_home_feedback.load().is_none());
        assert_eq!(
            ambient.load(Relaxed),
            -creaking.get_ambient_sound_interval()
        );
        ambient.store(17, Relaxed);
        assert!(creaking.prepare_mob_tick());
        assert_eq!(ambient.load(Relaxed), 17);
        assert!(creaking.mob_entity.living_entity.is_alive());

        world.level.mark_chunks_as_newly_watched(&[chunk_pos]);
        creaking.get_entity().set_pos(home.east().to_centered_f64());
        assert_eq!(creaking.get_entity().chunk_pos.load(), chunk_pos);
        assert!(world.level.is_chunk_retained(&chunk_pos));
        assert!(world.level.mark_chunk_as_not_watched(chunk_pos));
        assert!(!world.level.is_chunk_retained(&chunk_pos));

        world.set_block_state(&home, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        assert!(creaking.prepare_mob_tick());
        assert!(creaking.mob_entity.living_entity.is_dead_or_dying());
        assert!(
            creaking
                .home_chunk_ticket
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn legacy_home_preserves_its_format_until_the_heart_can_adopt()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let creaking = CreakingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::CREAKING,
        ));
        let home = BlockPos::new(32, 64, 0);
        let mut coords = NbtCompound::new();
        coords.put_int("x", 32);
        coords.put_int("y", 64);
        coords.put_int("z", 0);
        let mut legacy = NbtCompound::new();
        legacy.put_compound("home_pos", coords);
        creaking.mob_read_nbt(&legacy);
        assert_eq!(creaking.get_home_pos(), Some(home));
        assert!(!creaking.prepare_mob_tick());

        let mut before_home_load = NbtCompound::new();
        creaking.mob_write_nbt(&mut before_home_load);
        assert!(before_home_load.get_compound("home_pos").is_some());
        creaking.mob_read_nbt(&before_home_load);

        let chunk_pos = home.chunk_position();
        // Historical trees can have only the raw block in an inactive chunk.
        let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
        let state = CreakingHeartLikeProperties {
            natural: true,
            creaking_heart_state: CreakingHeartState::Dormant,
            ..CreakingHeartLikeProperties::default(&Block::CREAKING_HEART)
        }
        .to_state_id(&Block::CREAKING_HEART);
        chunk.set_block_absolute_y(0, 64, 0, state);
        assert!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
        // A malformed entry must not trigger recovery of every raw heart in this chunk.
        let corrupt = home.east();
        chunk.set_block_absolute_y(1, 64, 0, state);
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(corrupt, NbtCompound::new());
        assert!(matches!(
            world.get_block_entity_if_chunk_loaded(&corrupt),
            crate::world::BlockEntityLookup::Loaded(None)
        ));
        assert!(
            !chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains_key(&home)
        );

        assert!(creaking.prepare_mob_tick());
        assert!(creaking.mob_entity.living_entity.is_alive());
        assert!(
            world
                .get_block_entity(&home)
                .as_deref()
                .is_some_and(|heart| creaking.linked_heart(heart).is_some())
        );

        assert_eq!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&home)
                .and_then(|tag| tag.get_uuid("creaking")),
            Some(creaking.get_entity().entity_uuid),
        );
        let mut migrated = NbtCompound::new();
        creaking.mob_write_nbt(&mut migrated);
        assert_eq!(
            migrated.get("home_pos").and_then(block_pos_from_tag),
            Some(home),
        );
        world.level.shutdown().await;
        Ok(())
    }
}
