use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::{entity::EntityType, world::WorldEvent};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    block::entities::BlockEntity, entity::EntityBase, entity::mob::spawn::finalize_spawn,
    world::World,
};

const DELAY_TAG: &str = "Delay";

#[derive(Clone, Copy)]
pub(crate) struct SpawnerParams {
    pub delay: i32,
    pub min_delay: i32,
    pub max_delay: i32,
    pub spawn_count: i32,
    pub spawn_range: i32,
    pub max_nearby_entities: i32,
    pub required_player_range: i32,
    pub entity_type: Option<&'static EntityType>,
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
        let mut entity_nbt = NbtCompound::new();
        entity_nbt.put_string("id", format!("minecraft:{}", entity_type.resource_name));
        spawn_entry.put_compound("entity", entity_nbt);
        nbt.put_compound("SpawnData", spawn_entry);
    }
}

pub(crate) fn parse_spawner_nbt(nbt: &NbtCompound) -> SpawnerParams {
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

    let entity_type = nbt
        .get_compound("SpawnData")
        .and_then(|data| {
            data.get_compound("entity")
                .and_then(|entity| entity.get_string("id"))
                .or_else(|| data.get_string("id"))
        })
        .or_else(|| {
            nbt.get_list("SpawnPotentials")
                .and_then(|list| list.first())
                .and_then(|tag| tag.extract_compound())
                .and_then(|entry| {
                    entry
                        .get_compound("data")
                        .and_then(|data| {
                            data.get_compound("entity")
                                .and_then(|entity| entity.get_string("id"))
                                .or_else(|| data.get_string("id"))
                        })
                        .or_else(|| {
                            entry
                                .get_compound("entity")
                                .and_then(|entity| entity.get_string("id"))
                        })
                })
        })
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

    let inflate = f64::from(params.spawn_range);
    let search_box = pumpkin_util::math::boundingbox::BoundingBox::new(
        Vector3::new(
            f64::from(position.0.x) - inflate,
            f64::from(position.0.y) - inflate,
            f64::from(position.0.z) - inflate,
        ),
        Vector3::new(
            f64::from(position.0.x + 1) + inflate,
            f64::from(position.0.y + 1) + inflate,
            f64::from(position.0.z + 1) + inflate,
        ),
    );
    let nearby_count = world
        .entities
        .load()
        .iter()
        .filter(|e| {
            let ent = e.get_entity();
            ent.entity_type.id == entity_type.id && ent.bounding_box.load().intersects(&search_box)
        })
        .count();

    if nearby_count as i32 >= params.max_nearby_entities {
        reset_spawner_delay(delay, params.min_delay, params.max_delay, on_reset);
        return;
    }

    let spawn_range = params.spawn_range;
    let mut spawned_any = false;
    let mut cancelled_any = false;
    for _ in 0..params.spawn_count {
        let pos = position.0;

        let spawn_pos = Vector3::new(
            f64::from(pos.x)
                + (rand::random::<f64>() - rand::random::<f64>()) * f64::from(spawn_range)
                + 0.5,
            f64::from(pos.y + rand::random_range(0..3) - 1),
            f64::from(pos.z)
                + (rand::random::<f64>() - rand::random::<f64>()) * f64::from(spawn_range)
                + 0.5,
        );
        if !world.is_space_empty(entity_type.get_spawn_bounding_box(
            spawn_pos.x,
            spawn_pos.y,
            spawn_pos.z,
        )) || !crate::entity::r#type::check_spawn_rules(
            entity_type,
            world.as_ref(),
            &BlockPos::floored_v(spawn_pos),
            world.is_thundering(),
            crate::entity::mob::spawn::EntitySpawnReason::Spawner,
        ) {
            continue;
        }
        let entity =
            crate::entity::r#type::from_type(entity_type, spawn_pos, world, uuid::Uuid::new_v4());
        let yaw = rand::random::<f32>() * 360.0;
        entity.get_entity().set_rotation(yaw, 0.0);

        let mut event = crate::plugin::api::events::entity::spawner_spawn::SpawnerSpawnEvent::new(
            entity.get_entity().entity_id,
            position,
        );
        if let Some(server) = world.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            cancelled_any = true;
            continue;
        }

        // TODO: support SpawnData NBT (`entity` tag, custom_spawn_rules, equipment).
        finalize_spawn(
            &entity,
            world,
            crate::entity::mob::spawn::EntitySpawnReason::Spawner,
            None,
        );
        world.spawn_entity(entity);
        world.sync_world_event(WorldEvent::ParticlesMobblockSpawn, position, 0);
        spawned_any = true;
    }
    if spawned_any || cancelled_any {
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

    fn tick(&self, world: &Arc<World>) {
        tick_spawner(world, self.position, &self.delay, &self.params(), || {
            world.add_synced_block_event(self.position, 1, 0);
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

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
