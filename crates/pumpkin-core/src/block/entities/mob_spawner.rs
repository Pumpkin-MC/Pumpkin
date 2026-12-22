use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::{Block, entity::EntityType, world::WorldEvent};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};
use rand::RngExt;

use crate::entity::r#type::{from_type, load_entity, self_and_passengers};
use crate::{
    block::entities::BlockEntity, entity::EntityBase, entity::mob::spawn::finalize_spawn,
    world::World,
};

const DELAY_TAG: &str = "Delay";

pub(crate) struct SpawnerParams {
    pub delay: i32,
    pub min_delay: i32,
    pub max_delay: i32,
    pub spawn_count: i32,
    pub spawn_range: i32,
    pub max_nearby_entities: i32,
    pub required_player_range: i32,
    pub entity_type: Option<&'static EntityType>,
    pub entity_nbt: Option<Arc<NbtCompound>>,
}

pub(crate) fn write_spawner_params_nbt(params: &SpawnerParams, nbt: &mut NbtCompound) {
    nbt.put_short(DELAY_TAG, params.delay as i16);
    nbt.put_short("MinSpawnDelay", params.min_delay as i16);
    nbt.put_short("MaxSpawnDelay", params.max_delay as i16);
    nbt.put_short("SpawnCount", params.spawn_count as i16);
    nbt.put_short("SpawnRange", params.spawn_range as i16);
    nbt.put_short("MaxNearbyEntities", params.max_nearby_entities as i16);
    nbt.put_short("RequiredPlayerRange", params.required_player_range as i16);

    if let Some(entity_type) = params.entity_type {
        let mut spawn_entry = NbtCompound::new();
        let mut entity_nbt = params.entity_nbt.as_deref().cloned().unwrap_or_default();
        entity_nbt.put_string("id", format!("minecraft:{}", entity_type.resource_name));
        spawn_entry.put_compound("entity", entity_nbt);
        nbt.put_compound("SpawnData", spawn_entry);
    }
}

pub(crate) fn parse_spawner_nbt(nbt: &NbtCompound) -> SpawnerParams {
    fn entity_tag(data: &NbtCompound) -> Option<&NbtCompound> {
        let entity = data.get_compound("entity").unwrap_or(data);
        entity.get_string("id").map(|_| entity)
    }

    let get_num = |name: &str| {
        nbt.get_short(name)
            .map(i32::from)
            .or_else(|| nbt.get_int(name))
            .or_else(|| nbt.get_byte(name).map(i32::from))
    };

    let delay = get_num(DELAY_TAG).unwrap_or(MobSpawnerBlockEntity::DEFAULT_DELAY);
    let min_delay =
        get_num("MinSpawnDelay").unwrap_or(MobSpawnerBlockEntity::DEFAULT_MIN_SPAWN_DELAY);
    let max_delay =
        get_num("MaxSpawnDelay").unwrap_or(MobSpawnerBlockEntity::DEFAULT_MAX_SPAWN_DELAY);
    let spawn_count = get_num("SpawnCount").unwrap_or(MobSpawnerBlockEntity::DEFAULT_SPAWN_COUNT);
    let spawn_range = get_num("SpawnRange").unwrap_or(MobSpawnerBlockEntity::DEFAULT_SPAWN_RANGE);
    let max_nearby_entities =
        get_num("MaxNearbyEntities").unwrap_or(MobSpawnerBlockEntity::DEFAULT_MAX_NEARBY_ENTITIES);
    let required_player_range = get_num("RequiredPlayerRange")
        .unwrap_or(MobSpawnerBlockEntity::DEFAULT_REQUIRED_PLAYER_RANGE);

    let entity = nbt
        .get_compound("SpawnData")
        .and_then(entity_tag)
        .or_else(|| {
            let entry = nbt
                .get_list("SpawnPotentials")?
                .first()?
                .extract_compound()?;
            entry
                .get_compound("data")
                .and_then(entity_tag)
                .or_else(|| entity_tag(entry))
        });
    let entity_type = entity
        .and_then(|tag| tag.get_string("id"))
        .or_else(|| nbt.get_string("EntityId"))
        .and_then(EntityType::from_name);

    SpawnerParams {
        delay,
        min_delay,
        max_delay,
        spawn_count,
        spawn_range,
        max_nearby_entities,
        required_player_range,
        entity_type,
        entity_nbt: entity
            .filter(|tag| tag.child_tags.len() > 1)
            .cloned()
            .map(Arc::new),
    }
}

fn reset_spawner_delay<F: FnOnce()>(
    delay: &AtomicI32,
    min_delay: i32,
    max_delay: i32,
    on_reset: F,
) {
    delay.store(
        if max_delay <= min_delay {
            min_delay
        } else {
            min_delay + rand::random_range(0..max_delay - min_delay)
        },
        Ordering::Relaxed,
    );
    on_reset();
}

fn is_near_player(world: &World, position: BlockPos, required_player_range: i32) -> bool {
    let center = position.to_centered_f64();
    let max_player_dist_sq = f64::from(required_player_range).powi(2);
    world.players.load().iter().any(|p| {
        p.gamemode.load() != pumpkin_util::GameMode::Spectator
            && p.living_entity.health.load() > 0.0
            && p.get_entity().pos.load().squared_distance_to_vec(&center) < max_player_dist_sq
    })
}

pub(super) fn spawn_position(
    entity_nbt: Option<&NbtCompound>,
    spawner_pos: BlockPos,
    spawn_range: i32,
) -> Vector3<f64> {
    let mut rng = rand::rng();
    entity_nbt
        .and_then(|tag| tag.get_list("Pos"))
        .and_then(|pos| {
            let [x, y, z] = pos else { return None };
            Some(Vector3::new(
                x.as_numeric_double()?,
                y.as_numeric_double()?,
                z.as_numeric_double()?,
            ))
        })
        .filter(|pos| pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite())
        .unwrap_or_else(|| {
            Vector3::new(
                f64::from(spawner_pos.0.x)
                    + (rng.random::<f64>() - rng.random::<f64>()) * f64::from(spawn_range)
                    + 0.5,
                f64::from(spawner_pos.0.y + rng.random_range(0..3) - 1),
                f64::from(spawner_pos.0.z)
                    + (rng.random::<f64>() - rng.random::<f64>()) * f64::from(spawn_range)
                    + 0.5,
            )
        })
}

pub(super) fn spawn_with_passengers(world: &Arc<World>, entities: &[Arc<dyn EntityBase>]) -> bool {
    let Some((root, passengers)) = entities.split_first() else {
        return false;
    };
    if entities.iter().any(|entity| {
        world
            .get_entity_by_uuid(entity.get_entity().entity_uuid)
            .is_some()
    }) || !world.spawn_entity(root.clone())
    {
        return false;
    }
    // Parents come first. A cancelled spawn must not leave a saved rider or spawn its children.
    for passenger in passengers {
        let Some(vehicle) = passenger.get_entity().get_vehicle() else {
            continue;
        };
        let parent = vehicle.get_entity();
        if world.get_entity_by_id(parent.entity_id).is_some() {
            let id = passenger.get_entity().entity_id;
            if !world.spawn_entity(passenger.clone()) {
                parent.remove_passenger_sync(id);
            }
        }
    }

    true
}

pub(crate) fn tick_spawner<F: FnOnce()>(
    world: &Arc<World>,
    position: BlockPos,
    delay: &AtomicI32,
    params: &SpawnerParams,
    on_reset: F,
) {
    let Some(entity_type) = params.entity_type else {
        return;
    };

    if !world.level_info.load().game_rules.spawner_blocks_work
        || !is_near_player(world, position, params.required_player_range)
    {
        return;
    }

    if delay.load(Ordering::Relaxed) < 0 {
        reset_spawner_delay(delay, params.min_delay, params.max_delay, on_reset);
        return;
    }
    if delay.load(Ordering::Relaxed) > 0 {
        delay.fetch_sub(1, Ordering::Relaxed);
        return;
    }

    let search_box = BoundingBox::from_block(&position).expand_all(f64::from(params.spawn_range));
    let entity_nbt = params.entity_nbt.as_deref();
    let mut reset_delay = false;
    for _ in 0..params.spawn_count {
        let spawn_pos = spawn_position(entity_nbt, position, params.spawn_range);
        let spawn_block_pos = BlockPos::floored_v(spawn_pos);
        if !World::is_valid(spawn_block_pos) {
            continue;
        }
        let spawn_box = entity_type.get_spawn_bounding_box(spawn_pos.x, spawn_pos.y, spawn_pos.z);
        if !world.is_space_empty(spawn_box)
            || !world.no_entity_collision(None, spawn_box)
            || !crate::entity::r#type::check_spawn_rules(
                entity_type,
                world.as_ref(),
                &spawn_block_pos,
                world.is_thundering(),
                crate::entity::mob::spawn::EntitySpawnReason::Spawner,
            )
        {
            continue;
        }
        if world
            .get_entities_of_type_at_box(&search_box, |ty| ty.id == entity_type.id)
            .len() as i32
            >= params.max_nearby_entities
        {
            reset_spawner_delay(delay, params.min_delay, params.max_delay, on_reset);
            return;
        }
        let entity = entity_nbt.map_or_else(
            || from_type(entity_type, spawn_pos, world, uuid::Uuid::new_v4()),
            |tag| load_entity(entity_type, spawn_pos, tag, world),
        );
        let entities = self_and_passengers(&entity);
        for loaded in &entities {
            loaded.get_entity().set_pos(spawn_pos);
        }
        entity
            .get_entity()
            .set_rotation(rand::random::<f32>() * 360.0, 0.0);
        if entity
            .get_mob()
            .is_some_and(|mob| !mob.check_spawn_obstruction(world.as_ref()))
        {
            continue;
        }

        let mut event = crate::plugin::api::events::entity::spawner_spawn::SpawnerSpawnEvent::new(
            entity.get_entity().entity_id,
            position,
        );
        if let Some(server) = world.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            reset_delay = true;
            continue;
        }

        if entity_nbt.is_none() {
            finalize_spawn(
                &entity,
                world,
                crate::entity::mob::spawn::EntitySpawnReason::Spawner,
                None,
            );
        }
        if !spawn_with_passengers(world, &entities) {
            reset_delay = true;
            break;
        }
        world.sync_world_event(WorldEvent::ParticlesMobblockSpawn, position, 0);
        reset_delay = true;
    }
    if reset_delay {
        reset_spawner_delay(delay, params.min_delay, params.max_delay, on_reset);
    }
}

pub struct MobSpawnerBlockEntity {
    pub position: BlockPos,
    pub delay: AtomicI32,
    pub max_delay: i32,
    pub min_delay: i32,
    pub spawn_count: i32,
    pub spawn_range: i32,
    pub max_nearby_entities: i32,
    pub required_player_range: i32,
    pub entity_type: AtomicCell<Option<&'static EntityType>>,
    entity_nbt: Option<Arc<NbtCompound>>,
}

impl MobSpawnerBlockEntity {
    pub const ID: &'static str = "minecraft:mob_spawner";
    pub const DEFAULT_DELAY: i32 = 20;
    pub const DEFAULT_MAX_SPAWN_DELAY: i32 = 800;
    pub const DEFAULT_MIN_SPAWN_DELAY: i32 = 200;
    pub const DEFAULT_SPAWN_COUNT: i32 = 4;
    pub const DEFAULT_SPAWN_RANGE: i32 = 4;
    pub const DEFAULT_MAX_NEARBY_ENTITIES: i32 = 6;
    pub const DEFAULT_REQUIRED_PLAYER_RANGE: i32 = 16;

    pub(crate) fn delay_changed(&self, saved: &NbtCompound) -> bool {
        i32::from(self.delay.load(Ordering::Relaxed) as i16)
            != saved
                .get_numeric_int(DELAY_TAG)
                .unwrap_or(Self::DEFAULT_DELAY)
    }

    #[must_use]
    pub const fn new(position: BlockPos, entity_type: Option<&'static EntityType>) -> Self {
        Self {
            position,
            delay: AtomicI32::new(Self::DEFAULT_DELAY),
            max_delay: Self::DEFAULT_MAX_SPAWN_DELAY,
            min_delay: Self::DEFAULT_MIN_SPAWN_DELAY,
            spawn_count: Self::DEFAULT_SPAWN_COUNT,
            spawn_range: Self::DEFAULT_SPAWN_RANGE,
            max_nearby_entities: Self::DEFAULT_MAX_NEARBY_ENTITIES,
            required_player_range: Self::DEFAULT_REQUIRED_PLAYER_RANGE,
            entity_type: AtomicCell::new(entity_type),
            entity_nbt: None,
        }
    }

    fn params(&self) -> SpawnerParams {
        SpawnerParams {
            delay: self.delay.load(Ordering::Relaxed),
            min_delay: self.min_delay,
            max_delay: self.max_delay,
            spawn_count: self.spawn_count,
            spawn_range: self.spawn_range,
            max_nearby_entities: self.max_nearby_entities,
            required_player_range: self.required_player_range,
            entity_type: self.entity_type.load(),
            entity_nbt: self.entity_nbt.clone(),
        }
    }

    pub fn write_spawner_nbt(&self, nbt: &mut NbtCompound) {
        write_spawner_params_nbt(&self.params(), nbt);
    }

    pub fn set_entity_type(&self, entity_type: &'static EntityType) {
        self.entity_type.store(Some(entity_type));
    }
}

impl BlockEntity for MobSpawnerBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        tick_spawner(world, self.position, &self.delay, &self.params(), || {
            world.add_synced_block_event(self.position, &Block::SPAWNER, 1, 0);
        });
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let params = parse_spawner_nbt(nbt);
        Self {
            position,
            delay: AtomicI32::new(params.delay),
            max_delay: params.max_delay,
            min_delay: params.min_delay,
            spawn_count: params.spawn_count,
            spawn_range: params.spawn_range,
            max_nearby_entities: params.max_nearby_entities,
            required_player_range: params.required_player_range,
            entity_type: AtomicCell::new(params.entity_type),
            entity_nbt: params.entity_nbt,
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_spawner_nbt(nbt);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut final_nbt = NbtCompound::new();
        self.write_spawner_nbt(&mut final_nbt);
        Some(final_nbt)
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let entity_id = self.entity_type.load().map_or_else(String::new, |et| {
            super::bedrock::bedrock_item_name(et.resource_name)
        });
        Some(
            super::bedrock::BedrockBlockActorBuilder::new("MobSpawner", self.position)
                .movable(false)
                .put_string("EntityIdentifier", entity_id)
                .put_short("Delay", self.delay.load(Ordering::Relaxed) as i16)
                .put_short("MinSpawnDelay", self.min_delay as i16)
                .put_short("MaxSpawnDelay", self.max_delay as i16)
                .put_short("SpawnCount", self.spawn_count as i16)
                .put_short("MaxNearbyEntities", self.max_nearby_entities as i16)
                .put_short("RequiredPlayerRange", self.required_player_range as i16)
                .put_short("SpawnRange", self.spawn_range as i16)
                .put_float("DisplayEntityWidth", 0.8)
                .put_float("DisplayEntityHeight", 1.8)
                .put_float("DisplayEntityScale", 1.0)
                .finish(),
        )
    }

    fn has_unsaved_changes(&self, saved: &NbtCompound) -> bool {
        self.is_dirty() || self.delay_changed(saved)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::GameMode;
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configured_slime_keeps_its_size_after_reload() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let _player = server
            .spawn_simulated_player(
                &world,
                "SpawnerTest",
                Vector3::new(3.5, 64.0, 8.5),
                GameMode::Survival,
            )
            .await?;

        let mut entity = NbtCompound::new();
        entity.put_string("id", "minecraft:slime".to_string());
        entity.put_int("Size", 2);
        entity.put_list("Pos", vec![10.5.into(), 64.0.into(), 8.5.into()]);
        let mut data = NbtCompound::new();
        data.put_compound("entity", entity);
        let mut tag = NbtCompound::new();
        tag.put_compound("SpawnData", data);
        tag.put_short("Delay", 0);
        tag.put_short("SpawnCount", 1);
        let mut saved = NbtCompound::new();
        MobSpawnerBlockEntity::from_nbt(&tag, pos).write_nbt(&mut saved);
        MobSpawnerBlockEntity::from_nbt(&saved, pos).tick(&world);

        let entities = world.entities.load_full();
        let slime = entities
            .iter()
            .find_map(|entity| entity.get_mob()?.as_cube_mob())
            .ok_or("No slime spawned")?;
        assert_eq!(slime.get_size(), 3);
        assert_eq!(slime.get_entity().pos.load(), Vector3::new(10.5, 64.0, 8.5));
        server.shutdown().await;
        Ok(())
    }
}
