use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

use arc_swap::{ArcSwap, ArcSwapOption};
use pumpkin_data::{
    Block,
    entity::{EntityStatus, EntityType},
    game_event::GameEvent,
    tag::{self, Taggable},
    world::WorldEvent,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};
use rand::{RngExt, seq::IndexedRandom};

use super::spawn_data::{SpawnData, load_spawner_entity};
use crate::{
    block::entities::BlockEntity,
    entity::{
        EntityBase,
        mob::spawn::{EntitySpawnReason, finalize_spawn},
        r#type::self_and_passengers,
        vehicle::boat::is_chest_boat,
    },
    world::{World, game_event::GameEventContext},
};

const DELAY_TAG: &str = "Delay";

type SpawnEntry = ArcSwap<SpawnData>;

pub struct BaseSpawner {
    pub delay: AtomicI32,
    pub min_delay: i32,
    pub max_delay: i32,
    pub spawn_count: i32,
    pub spawn_range: i32,
    pub max_nearby_entities: i32,
    pub required_player_range: i32,
    // A selected potential and the current entry share egg edits, unlike separately decoded tags.
    next_spawn_data: ArcSwapOption<SpawnEntry>,
    potentials: Vec<(i32, Arc<SpawnEntry>)>,
}

impl BaseSpawner {
    pub(crate) fn new(entity_type: Option<&'static EntityType>) -> Self {
        Self {
            delay: AtomicI32::new(MobSpawnerBlockEntity::DEFAULT_DELAY),
            min_delay: MobSpawnerBlockEntity::DEFAULT_MIN_SPAWN_DELAY,
            max_delay: MobSpawnerBlockEntity::DEFAULT_MAX_SPAWN_DELAY,
            spawn_count: MobSpawnerBlockEntity::DEFAULT_SPAWN_COUNT,
            spawn_range: MobSpawnerBlockEntity::DEFAULT_SPAWN_RANGE,
            max_nearby_entities: MobSpawnerBlockEntity::DEFAULT_MAX_NEARBY_ENTITIES,
            required_player_range: MobSpawnerBlockEntity::DEFAULT_REQUIRED_PLAYER_RANGE,
            next_spawn_data: ArcSwapOption::from(
                entity_type
                    .map(SpawnData::from_entity_type)
                    .map(ArcSwap::from_pointee)
                    .map(Arc::new),
            ),
            potentials: Vec::new(),
        }
    }

    pub(crate) fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_update_tag(nbt);
        nbt.put_list(
            "SpawnPotentials",
            self.potentials
                .iter()
                .map(|(weight, data)| {
                    let mut entry = NbtCompound::new();
                    entry.put_int("weight", *weight);
                    entry.put_compound("data", data.load().to_nbt());
                    entry.into()
                })
                .collect(),
        );
    }

    fn write_update_tag(&self, nbt: &mut NbtCompound) {
        nbt.put_short(DELAY_TAG, self.delay.load(Ordering::Relaxed) as i16);
        nbt.put_short("MinSpawnDelay", self.min_delay as i16);
        nbt.put_short("MaxSpawnDelay", self.max_delay as i16);
        nbt.put_short("SpawnCount", self.spawn_count as i16);
        nbt.put_short("SpawnRange", self.spawn_range as i16);
        nbt.put_short("MaxNearbyEntities", self.max_nearby_entities as i16);
        nbt.put_short("RequiredPlayerRange", self.required_player_range as i16);

        if let Some(data) = self.next_spawn_data.load().as_ref() {
            nbt.put_compound("SpawnData", data.load().to_nbt());
        }
    }

    pub(crate) fn from_nbt(nbt: &NbtCompound) -> Self {
        let get_num = |name: &str| nbt.get_numeric_int(name);
        let delay = nbt
            .get_numeric_short(DELAY_TAG)
            .map_or(MobSpawnerBlockEntity::DEFAULT_DELAY, i32::from);
        let min_delay =
            get_num("MinSpawnDelay").unwrap_or(MobSpawnerBlockEntity::DEFAULT_MIN_SPAWN_DELAY);
        let max_delay =
            get_num("MaxSpawnDelay").unwrap_or(MobSpawnerBlockEntity::DEFAULT_MAX_SPAWN_DELAY);
        let spawn_count =
            get_num("SpawnCount").unwrap_or(MobSpawnerBlockEntity::DEFAULT_SPAWN_COUNT);
        let spawn_range =
            get_num("SpawnRange").unwrap_or(MobSpawnerBlockEntity::DEFAULT_SPAWN_RANGE);
        let max_nearby_entities = get_num("MaxNearbyEntities")
            .unwrap_or(MobSpawnerBlockEntity::DEFAULT_MAX_NEARBY_ENTITIES);
        let required_player_range = get_num("RequiredPlayerRange")
            .unwrap_or(MobSpawnerBlockEntity::DEFAULT_REQUIRED_PLAYER_RANGE);

        let next = nbt
            .get_compound("SpawnData")
            .and_then(SpawnData::from_nbt)
            .map(ArcSwap::from_pointee)
            .map(Arc::new);
        let potentials = nbt
            .get_list("SpawnPotentials")
            .and_then(|entries| {
                let mut total = 0i32;
                entries
                    .iter()
                    .map(|entry| {
                        let tag = entry.extract_compound()?;
                        let weight = tag.get_numeric_int("weight").filter(|w| *w >= 0)?;
                        total = total.checked_add(weight)?;
                        Some((
                            weight,
                            Arc::new(ArcSwap::from_pointee(SpawnData::from_nbt(
                                tag.get_compound("data")?,
                            )?)),
                        ))
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .unwrap_or_else(|| vec![(1, next.clone().unwrap_or_default())]);
        Self {
            delay: AtomicI32::new(delay),
            min_delay,
            max_delay,
            spawn_count,
            spawn_range,
            max_nearby_entities,
            required_player_range,
            next_spawn_data: ArcSwapOption::from(next),
            potentials,
        }
    }

    fn choose(&self) -> Option<Arc<SpawnEntry>> {
        self.potentials
            .choose_weighted(&mut rand::rng(), |(weight, _)| *weight)
            .ok()
            .map(|(_, data)| data.clone())
    }

    fn next(&self, on_change: &impl Fn()) -> Arc<SpawnEntry> {
        if let Some(data) = self.next_spawn_data.load_full() {
            return data;
        }
        let data = self.choose().unwrap_or_default();
        self.next_spawn_data.store(Some(data.clone()));
        on_change();
        data
    }
}

fn is_near_player(world: &World, position: BlockPos, required_player_range: i32) -> bool {
    let center = position.to_centered_f64();
    let max_player_dist_sq = f64::from(required_player_range).powi(2);
    world.players.load().iter().any(|p| {
        !p.is_spectator()
            && p.living_entity.is_alive()
            && (required_player_range < 0
                || p.get_entity().pos.load().squared_distance_to_vec(&center) < max_player_dist_sq)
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

fn same_spawn_class(a: &EntityType, b: &EntityType) -> bool {
    a.id == b.id
        || (a.has_built_in_tag(&tag::EntityType::MINECRAFT_BOAT)
            && a != &EntityType::BAMBOO_RAFT
            && b.has_built_in_tag(&tag::EntityType::MINECRAFT_BOAT)
            && b != &EntityType::BAMBOO_RAFT)
        || (is_chest_boat(a)
            && a != &EntityType::BAMBOO_CHEST_RAFT
            && is_chest_boat(b)
            && b != &EntityType::BAMBOO_CHEST_RAFT)
}

impl BaseSpawner {
    fn reset_delay(&self, on_change: &impl Fn(), on_reset: &impl Fn()) {
        let delay = if self.max_delay <= self.min_delay {
            self.min_delay
        } else {
            rand::random_range(self.min_delay..self.max_delay)
        };
        self.delay.store(delay, Ordering::Relaxed);
        if let Some(data) = self.choose() {
            self.next_spawn_data.store(Some(data));
            on_change();
        }
        on_reset();
    }

    fn can_spawn(
        world: &World,
        ty: &'static EntityType,
        data: &SpawnData,
        pos: Vector3<f64>,
        block_pos: &BlockPos,
    ) -> bool {
        let spawn_box = ty.get_spawn_bounding_box(pos.x, pos.y, pos.z);
        let min = spawn_box.min_block_pos().0;
        let max = spawn_box.max_block_pos().0;
        if !world.has_chunks_at(min.x - 1, min.z - 1, max.x + 1, max.z + 1)
            || !world.no_block_collision(spawn_box)
            || !world.no_entity_collision(None, spawn_box)
        {
            return false;
        }
        if let Some(rules) = &data.custom_spawn_rules {
            return (ty.category.is_friendly
                || world.level_info.load().difficulty != pumpkin_util::Difficulty::Peaceful)
                && rules.is_valid_position(world, block_pos);
        }
        crate::entity::r#type::check_spawn_rules(
            ty,
            world,
            block_pos,
            world.is_thundering(),
            EntitySpawnReason::Spawner,
        )
    }

    pub(crate) fn tick(
        &self,
        world: &Arc<World>,
        position: BlockPos,
        on_change: impl Fn(),
        on_reset: impl Fn(),
    ) {
        if !world.level_info.load().game_rules.spawner_blocks_work
            || !is_near_player(world, position, self.required_player_range)
        {
            return;
        }

        let reset = || self.reset_delay(&on_change, &on_reset);
        if self.delay.load(Ordering::Relaxed) == -1 {
            reset();
        }
        if self.delay.load(Ordering::Relaxed) > 0 {
            self.delay.fetch_sub(1, Ordering::Relaxed);
            return;
        }

        let search_box = BoundingBox::from_block(&position).expand_all(f64::from(self.spawn_range));
        let data = self.next(&on_change).load_full();
        let mut reset_delay = false;
        for _ in 0..self.spawn_count {
            let Some(entity_type) = data.entity_type() else {
                reset();
                return;
            };
            let spawn_pos = spawn_position(Some(&data.entity), position, self.spawn_range);
            let spawn_block_pos = BlockPos::floored_v(spawn_pos);
            if !World::is_valid(spawn_block_pos)
                || !Self::can_spawn(world, entity_type, &data, spawn_pos, &spawn_block_pos)
            {
                continue;
            }
            let Some(entity) = load_spawner_entity(entity_type, spawn_pos, &data.entity, world)
            else {
                reset();
                return;
            };
            let entities = self_and_passengers(&entity);
            for loaded in &entities {
                loaded.get_entity().set_pos(spawn_pos);
            }
            if world
                .get_entities_of_type_at_box(&search_box, |ty| same_spawn_class(ty, entity_type))
                .len() as i32
                >= self.max_nearby_entities
            {
                reset();
                return;
            }
            entity
                .get_entity()
                .set_rotation(rand::random::<f32>() * 360.0, 0.0);
            if entity.get_mob().is_some_and(|mob| {
                (data.custom_spawn_rules.is_none() && !mob.check_spawn_rules(world.as_ref()))
                    || !mob.check_spawn_obstruction(world.as_ref())
            }) {
                continue;
            }

            if world.cancelled_by_plugin(|| {
                crate::plugin::api::events::entity::spawner_spawn::SpawnerSpawnEvent::new(
                    entity.get_entity().entity_id,
                    position,
                )
            }) {
                reset_delay = true;
                continue;
            }

            if entity.get_mob().is_some() {
                if data.entity.child_tags.len() == 1 {
                    finalize_spawn(&entity, world, EntitySpawnReason::Spawner, None);
                }
                if let Some(table) = &data.equipment {
                    table.equip(world, entity.as_ref());
                }
            }
            if !spawn_with_passengers(world, &entities) {
                reset_delay = true;
                break;
            }
            world.sync_world_event(WorldEvent::ParticlesMobblockSpawn, position, 0);
            world.emit_game_event_with_context(
                GameEvent::EntityPlace.name(),
                spawn_block_pos.to_centered_f64(),
                &GameEventContext::new(Some(entity.as_ref()), None),
            );
            if entity.get_mob().is_some() {
                world.broadcast_entity_event(
                    entity.get_entity(),
                    EntityStatus::SilverfishMergeAnim,
                    ActorEventID::None,
                );
            }
            reset_delay = true;
        }
        if reset_delay {
            reset();
        }
    }
}

pub struct MobSpawnerBlockEntity {
    pub position: BlockPos,
    spawner: BaseSpawner,
}

impl std::ops::Deref for MobSpawnerBlockEntity {
    type Target = BaseSpawner;

    fn deref(&self) -> &Self::Target {
        &self.spawner
    }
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
    pub fn new(position: BlockPos, entity_type: Option<&'static EntityType>) -> Self {
        Self {
            position,
            spawner: BaseSpawner::new(entity_type),
        }
    }

    pub fn write_spawner_nbt(&self, nbt: &mut NbtCompound) {
        self.spawner.write_nbt(nbt);
    }

    pub fn set_entity_type(&self, entity_type: &'static EntityType) {
        self.set_entity_data(entity_type, None);
    }

    pub(crate) fn set_entity_data(&self, ty: &'static EntityType, tag: Option<&NbtCompound>) {
        self.next(&|| {}).rcu(|current| {
            let mut data = (**current).clone();
            data.set_entity(ty, tag);
            Arc::new(data)
        });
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
        self.spawner.tick(
            world,
            self.position,
            || {
                if let Some(entity) = world.get_live_block_entity(&self.position)
                    && entity
                        .as_any()
                        .downcast_ref::<Self>()
                        .is_some_and(|live| std::ptr::eq(live, self))
                {
                    world.update_block_entity(&entity);
                }
            },
            || {
                world.add_synced_block_event(self.position, &Block::SPAWNER, 1, 0);
            },
        );
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        Self {
            position,
            spawner: BaseSpawner::from_nbt(nbt),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_spawner_nbt(nbt);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut final_nbt = NbtCompound::new();
        self.spawner.write_update_tag(&mut final_nbt);
        Some(final_nbt)
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let entity_id = self
            .spawner
            .next_spawn_data
            .load()
            .as_deref()
            .and_then(|entry| entry.load().entity_type())
            .map_or_else(String::new, |et| {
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

    #[test]
    fn egg_edits_only_the_selected_potential_and_syncs_the_current_entry()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut tag = NbtCompound::new();
        let mut entries = Vec::new();
        for (ty, weight) in [(&EntityType::PIG, 0), (&EntityType::SLIME, 3)] {
            let mut entry = NbtCompound::new();
            entry.put_int("weight", weight);
            entry.put_compound("data", SpawnData::from_entity_type(ty).to_nbt());
            entries.push(entry.into());
        }
        tag.put_list("SpawnPotentials", entries);
        tag.put_long("MinSpawnDelay", 451);
        let spawner = MobSpawnerBlockEntity::from_nbt(&tag, BlockPos::new(0, 0, 0));
        assert_eq!(
            spawner.next(&|| {}).load().entity_type(),
            Some(&EntityType::SLIME)
        );
        spawner.set_entity_type(&EntityType::COW);
        let mut saved = NbtCompound::new();
        spawner.write_nbt(&mut saved);
        let entries = saved
            .get_list("SpawnPotentials")
            .ok_or("missing potentials")?;
        assert_eq!(
            entries[0],
            tag.get_list("SpawnPotentials").ok_or("missing original")?[0]
        );
        assert_eq!(
            entries[1]
                .extract_compound()
                .and_then(|entry| entry.get_compound("data")),
            saved.get_compound("SpawnData")
        );
        spawner.reset_delay(&|| {}, &|| {});
        let update = spawner.update_packet_nbt().ok_or("missing update")?;
        assert!(update.get("SpawnPotentials").is_none());
        assert_eq!(update.get_short("MinSpawnDelay"), Some(451));
        assert_eq!(
            update
                .get_compound("SpawnData")
                .and_then(|data| data.get_compound("entity"))
                .and_then(|tag| tag.get_string("id")),
            Some("minecraft:cow")
        );
        Ok(())
    }

    #[test]
    fn missing_potentials_share_spawn_data_but_explicit_entries_are_independent() {
        let data = SpawnData::from_entity_type(&EntityType::PIG).to_nbt();
        let mut tag = NbtCompound::new();
        tag.put_compound("SpawnData", data.clone());
        let after_reset = |nbt: &NbtCompound| {
            let spawner = MobSpawnerBlockEntity::from_nbt(nbt, BlockPos::new(0, 0, 0));
            spawner.set_entity_type(&EntityType::COW);
            spawner.reset_delay(&|| {}, &|| {});
            spawner.next(&|| {}).load().entity_type()
        };
        assert_eq!(after_reset(&tag), Some(&EntityType::COW));

        let mut potential = NbtCompound::new();
        potential.put_int("weight", 1);
        potential.put_compound("data", data);
        tag.put_list("SpawnPotentials", vec![potential.into()]);
        assert_eq!(after_reset(&tag), Some(&EntityType::PIG));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn activation_and_delay_reset_follow_the_player_and_game_rule()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::game_rules::{GameRule, GameRuleValue};
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let player = server
            .spawn_simulated_player(
                &world,
                "RangeTester",
                Vector3::new(24.5, 64.5, 8.5),
                GameMode::Survival,
            )
            .await?;
        let mut tag = NbtCompound::new();
        tag.put_short("Delay", -1);
        tag.put_int("MinSpawnDelay", 30);
        tag.put_int("MaxSpawnDelay", 30);
        let spawner = MobSpawnerBlockEntity::from_nbt(&tag, pos);
        let tick = || {
            spawner.tick(&world);
            spawner.delay.load(Ordering::Relaxed)
        };
        assert_eq!(tick(), -1);
        player
            .player()
            .get_entity()
            .set_pos(Vector3::new(24.4, 64.5, 8.5));
        player.set_gamemode(GameMode::Spectator)?;
        assert_eq!(tick(), -1);
        player.set_gamemode(GameMode::Survival)?;
        world.set_game_rule(&GameRule::SpawnerBlocksWork, GameRuleValue::Bool(false));
        assert_eq!(tick(), -1);
        world.set_game_rule(&GameRule::SpawnerBlocksWork, GameRuleValue::Bool(true));
        assert_eq!(tick(), 29);
        spawner.delay.store(0, Ordering::Relaxed);
        assert_eq!(tick(), 30);
        assert!(is_near_player(&world, pos, -1));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn custom_light_limits_retry_and_apply_equipment_after_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::data_component_impl::EquipmentSlot;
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
                "LightTester",
                Vector3::new(3.5, 64.0, 8.5),
                GameMode::Survival,
            )
            .await?;

        let mut entity = NbtCompound::new();
        entity.put_string("id", "zombie".into());
        entity.put_list("Pos", vec![10.5.into(), 64.0.into(), 8.5.into()]);
        let mut equipment = NbtCompound::new();
        equipment.put_string(
            "loot_table",
            "minecraft:equipment/trial_chamber_melee".into(),
        );
        equipment.put_float("slot_drop_chances", 0.25);
        let mut data = NbtCompound::new();
        data.put_compound("entity", entity);
        data.put_compound("equipment", equipment);
        let mut tag = NbtCompound::new();
        tag.put_short("Delay", 0);
        tag.put_short("SpawnCount", 1);
        for limit in [15, 0] {
            let mut rules = NbtCompound::new();
            rules.put_int("block_light_limit", limit);
            data.put_compound("custom_spawn_rules", rules);
            tag.put_compound("SpawnData", data.clone());
            let mut saved = NbtCompound::new();
            MobSpawnerBlockEntity::from_nbt(&tag, pos).write_nbt(&mut saved);
            let spawner = MobSpawnerBlockEntity::from_nbt(&saved, pos);
            spawner.tick(&world);
            let delay = spawner.delay.load(Ordering::Relaxed);
            if limit == 15 {
                assert_eq!(delay, 0);
                assert!(world.entities.load().is_empty());
            } else {
                assert!((200..800).contains(&delay));
                let entities = world.entities.load_full();
                let mob = entities
                    .iter()
                    .find_map(|entity| entity.get_mob())
                    .ok_or("missing zombie")?;
                assert_eq!(
                    mob.get_mob_entity()
                        .drop_chance(&EquipmentSlot::MAIN_HAND)
                        .to_bits(),
                    0.25f32.to_bits()
                );
            }
        }
        server.shutdown().await;
        Ok(())
    }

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
