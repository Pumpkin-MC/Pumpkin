use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::{Block, entity::EntityType, world::WorldEvent};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};

use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::random::RandomImpl;

use crate::entity::r#type::{from_type, load_entity, self_and_passengers};
use crate::{
    block::entities::BlockEntity, entity::EntityBase, entity::mob::spawn::finalize_spawn,
    world::World,
};

const DELAY_TAG: &str = "Delay";

fn reset_spawner_delay<F: FnOnce()>(
    world: &World,
    delay: &AtomicI32,
    min_delay: i32,
    max_delay: i32,
    on_reset: F,
) {
    delay.store(
        max_delay
            .checked_sub(min_delay)
            .filter(|span| *span > 0)
            .map_or(min_delay, |span| {
                min_delay
                    + world
                        .random
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .next_bounded_i32(span)
            }),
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
    world: &World,
    entity_nbt: Option<&NbtCompound>,
    spawner_pos: BlockPos,
    spawn_range: i32,
) -> Vector3<f64> {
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
            let mut rng = world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Vector3::new(
                f64::from(spawner_pos.0.x)
                    + (rng.next_f64() - rng.next_f64()) * f64::from(spawn_range)
                    + 0.5,
                f64::from(spawner_pos.0.y + rng.next_bounded_i32(3) - 1),
                f64::from(spawner_pos.0.z)
                    + (rng.next_f64() - rng.next_f64()) * f64::from(spawn_range)
                    + 0.5,
            )
        })
}

pub(super) fn equip_spawned_entity(world: &Arc<World>, entity: &dyn EntityBase, equip: &str) {
    equip_from_table(world, entity, equip, None);
}

fn equip_from_table(
    world: &Arc<World>,
    entity: &dyn EntityBase,
    equip: &str,
    config: Option<&NbtCompound>,
) {
    use pumpkin_data::data_component_impl::EquipmentSlot;
    if let Some(loot_table) = world.get_loot_table(equip)
        && let Some(living) = entity.get_living_entity()
    {
        let seed = rand::random::<i64>();
        let items = loot_table.generate_loot_with_context(
            seed,
            &crate::world::loot::LootContextParameters {
                world: Some(world),
                ..Default::default()
            },
        );
        let mut chances = living
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut equipment_changes = Vec::new();
        for item in items {
            let slot = item
                .get_data_component::<pumpkin_data::data_component_impl::EquippableImpl>()
                .map_or(EquipmentSlot::MAIN_HAND, |eq| eq.slot.clone());
            if let Some(chance) = config.and_then(|data| {
                data.get_numeric_float("slot_drop_chances").or_else(|| {
                    data.get_compound("slot_drop_chances")?
                        .get_numeric_float(slot.to_name())
                })
            }) {
                chances.insert(slot.clone(), chance);
            }
            equipment.put(&slot, item.clone());
            equipment_changes.push((slot, item));
        }
        drop(equipment);
        drop(chances);
        living.send_equipment_changes(&equipment_changes);
    }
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

fn valid_spawner_position(
    world: &World,
    entity_type: &'static EntityType,
    spawn_pos: Vector3<f64>,
    custom: Option<&NbtCompound>,
) -> bool {
    let spawn_block_pos = BlockPos::floored_v(spawn_pos);
    if !World::is_valid(spawn_block_pos) {
        return false;
    }
    let spawn_box = entity_type.get_spawn_bounding_box(spawn_pos.x, spawn_pos.y, spawn_pos.z);
    world.is_space_empty(spawn_box)
        && world.no_entity_collision(None, spawn_box)
        && custom.map_or_else(
            || {
                crate::entity::r#type::check_spawn_rules(
                    entity_type,
                    world,
                    &spawn_block_pos,
                    world.is_thundering(),
                    crate::entity::mob::spawn::EntitySpawnReason::Spawner,
                )
            },
            |rules| custom_spawn_allowed(world, entity_type, &spawn_block_pos, rules),
        )
}

fn prepare_spawn_group(
    world: &World,
    entity: &Arc<dyn EntityBase>,
    spawn_pos: Vector3<f64>,
) -> Vec<Arc<dyn EntityBase>> {
    let entities = self_and_passengers(entity);
    for loaded in &entities {
        loaded.get_entity().set_pos(spawn_pos);
    }
    let yaw = world
        .random
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .next_f32()
        * 360.0;
    entity.get_entity().set_rotation(yaw, 0.0);
    entities
}

fn tick_spawner<F: Fn()>(
    host: &MobSpawnerBlockEntity,
    world: &Arc<World>,
    position: BlockPos,
    delay: &AtomicI32,
    on_reset: F,
) {
    if !world.level_info.load().game_rules.spawner_blocks_work
        || !is_near_player(world, position, host.required_player_range)
    {
        return;
    }

    if delay.load(Ordering::Relaxed) == -1 {
        reset_spawner_delay(world, delay, host.min_delay, host.max_delay, &on_reset);
    }
    if delay.load(Ordering::Relaxed) > 0 {
        delay.fetch_sub(1, Ordering::Relaxed);
        return;
    }

    host.ensure_selected(world);
    let next = host.next.load_full();
    let Some(entity_type) = host.entity_type.load() else {
        if host.spawn_count > 0 {
            reset_spawner_delay(world, delay, host.min_delay, host.max_delay, on_reset);
        }
        return;
    };
    let search_box = BoundingBox::from_block(&position).expand_all(f64::from(host.spawn_range));
    let entity_nbt = next
        .as_deref()
        .map(|data| data.get_compound("entity").unwrap_or(data))
        .filter(|tag| tag.child_tags.len() > 1);
    let custom = next
        .as_deref()
        .and_then(|data| data.get_compound("custom_spawn_rules"));
    let mut reset_delay = false;
    for _ in 0..host.spawn_count {
        let spawn_pos = spawn_position(world, entity_nbt, position, host.spawn_range);
        if !valid_spawner_position(world, entity_type, spawn_pos, custom) {
            continue;
        }
        if world
            .get_entities_of_type_at_box(&search_box, |ty| ty.id == entity_type.id)
            .len() as i32
            >= host.max_nearby_entities
        {
            reset_spawner_delay(world, delay, host.min_delay, host.max_delay, on_reset);
            return;
        }
        let entity = entity_nbt.map_or_else(
            || from_type(entity_type, spawn_pos, world, uuid::Uuid::new_v4()),
            |tag| load_entity(entity_type, spawn_pos, tag, world),
        );
        let entities = prepare_spawn_group(world, &entity, spawn_pos);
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
        if let Some(config) = next
            .as_deref()
            .and_then(|data| data.get_compound("equipment"))
            && let Some(table) = config.get_string("loot_table")
        {
            equip_from_table(world, entity.as_ref(), table, Some(config));
        }
        if !spawn_with_passengers(world, &entities) {
            reset_delay = true;
            break;
        }
        world.sync_world_event(WorldEvent::ParticlesMobblockSpawn, position, 0);
        world.emit_game_event_with_context(
            pumpkin_data::game_event::GameEvent::EntityPlace.name(),
            BlockPos::floored_v(spawn_pos).to_centered_f64(),
            &crate::world::game_event::GameEventContext::new(Some(entity.as_ref()), None),
        );
        reset_delay = true;
    }
    if reset_delay {
        reset_spawner_delay(world, delay, host.min_delay, host.max_delay, on_reset);
    }
}

fn custom_spawn_allowed(
    world: &World,
    kind: &EntityType,
    pos: &BlockPos,
    rules: &NbtCompound,
) -> bool {
    let allows = |key: &str, value: i32| {
        if let Some(exact) = rules.get_numeric_int(key) {
            return value == exact;
        }
        let limits = rules.get_compound(key);
        let min = limits
            .and_then(|tag| tag.get_int("min_inclusive"))
            .unwrap_or(0);
        let max = limits
            .and_then(|tag| tag.get_int("max_inclusive"))
            .unwrap_or(15);
        (min..=max).contains(&value)
    };
    (kind.category != &pumpkin_data::entity::MobCategory::MONSTER
        || world.level_info.load().difficulty != pumpkin_util::Difficulty::Peaceful)
        && allows(
            "block_light_limit",
            i32::from(world.get_block_light_level(pos).unwrap_or_default()),
        )
        && allows(
            "sky_light_limit",
            world.get_effective_sky_brightness(pos).max(0),
        )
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
    next: arc_swap::ArcSwapOption<NbtCompound>,
    potentials: Vec<NbtTag>,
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
            || self
                .next
                .load()
                .as_deref()
                .is_some_and(|selected| Some(selected) != saved.get_compound("SpawnData"))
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
            next: arc_swap::ArcSwapOption::const_empty(),
            potentials: Vec::new(),
        }
    }

    fn ensure_selected(&self, world: &World) {
        if self.entity_type.load().is_none() && self.next.load().is_none() {
            self.select_next(world);
        }
    }

    fn select_next(&self, world: &World) {
        let entries = self.potentials.iter().filter_map(|tag| {
            let entry = tag.extract_compound()?;
            let weight = entry.get_int("weight").unwrap_or(1).max(0);
            Some((weight, entry.get_compound("data").unwrap_or(entry)))
        });
        let Some(total) = entries
            .clone()
            .try_fold(0i32, |sum, (weight, _)| sum.checked_add(weight))
        else {
            return;
        };
        if total == 0 {
            return;
        }
        let mut pick = world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_bounded_i32(total);
        for (weight, data) in entries {
            if pick < weight {
                self.entity_type
                    .store(super::trial_spawner::SpawnData::from_nbt(data).entity_type);
                self.next.store(Some(Arc::new(data.clone())));
                return;
            }
            pick -= weight;
        }
    }

    pub(crate) fn tick_at(&self, world: &Arc<World>, position: BlockPos, on_reset: impl Fn()) {
        tick_spawner(self, world, position, &self.delay, || {
            self.select_next(world);
            on_reset();
        });
    }

    pub fn write_spawner_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_short(DELAY_TAG, self.delay.load(Ordering::Relaxed) as i16);
        nbt.put_short("MinSpawnDelay", self.min_delay as i16);
        nbt.put_short("MaxSpawnDelay", self.max_delay as i16);
        nbt.put_short("SpawnCount", self.spawn_count as i16);
        nbt.put_short("SpawnRange", self.spawn_range as i16);
        nbt.put_short("MaxNearbyEntities", self.max_nearby_entities as i16);
        nbt.put_short("RequiredPlayerRange", self.required_player_range as i16);

        if let Some(data) = self.next.load_full() {
            nbt.put_compound("SpawnData", (*data).clone());
        } else if let Some(entity_type) = self.entity_type.load() {
            let mut spawn_entry = NbtCompound::new();
            let mut entity_nbt = NbtCompound::new();
            entity_nbt.put_string("id", format!("minecraft:{}", entity_type.resource_name));
            spawn_entry.put_compound("entity", entity_nbt);
            nbt.put_compound("SpawnData", spawn_entry);
        }

        if !self.potentials.is_empty() {
            nbt.put_list("SpawnPotentials", self.potentials.clone());
        }
    }

    pub(crate) fn set_entity_type_from_egg(&self, entity_type: &'static EntityType, world: &World) {
        self.ensure_selected(world);
        self.set_entity_type(entity_type);
    }

    pub fn set_entity_type(&self, entity_type: &'static EntityType) {
        // BaseSpawner.setEntityId edits only the chosen entity. Its configured
        // NBT, custom spawn rules, equipment and future choices stay intact.
        self.next.rcu(|selected| {
            let mut data = selected.clone()?;
            let entry = Arc::make_mut(&mut data);
            let id = format!("minecraft:{}", entity_type.resource_name);
            if let Some(NbtTag::Compound(entity)) = entry.child_tags.get_mut("entity") {
                entity.put_string("id", id);
            } else {
                // Older saves can store the entity directly in SpawnData.
                entry.put_string("id", id);
            }
            Some(data)
        });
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
        self.tick_at(world, self.position, || {
            world.add_synced_block_event(self.position, &Block::SPAWNER, 1, 0);
        });
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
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

        let delay = get_num(DELAY_TAG).unwrap_or(Self::DEFAULT_DELAY);
        let min_delay = get_num("MinSpawnDelay").unwrap_or(Self::DEFAULT_MIN_SPAWN_DELAY);
        let max_delay = get_num("MaxSpawnDelay").unwrap_or(Self::DEFAULT_MAX_SPAWN_DELAY);
        let spawn_count = get_num("SpawnCount").unwrap_or(Self::DEFAULT_SPAWN_COUNT);
        let spawn_range = get_num("SpawnRange").unwrap_or(Self::DEFAULT_SPAWN_RANGE);
        let max_nearby_entities =
            get_num("MaxNearbyEntities").unwrap_or(Self::DEFAULT_MAX_NEARBY_ENTITIES);
        let required_player_range =
            get_num("RequiredPlayerRange").unwrap_or(Self::DEFAULT_REQUIRED_PLAYER_RANGE);

        let mut next = nbt
            .get_compound("SpawnData")
            .filter(|data| !data.child_tags.is_empty())
            .cloned();
        let entity = next.as_ref().and_then(entity_tag);
        let entity_type = entity
            .and_then(|tag| tag.get_string("id"))
            .or_else(|| nbt.get_string("EntityId"))
            .and_then(|id| EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id)));

        // Old saves may identify the selected entity only through EntityId.
        if entity.is_none()
            && let Some(kind) = entity_type
        {
            let data = next.get_or_insert_with(NbtCompound::new);
            let id = format!("minecraft:{}", kind.resource_name);
            if let Some(NbtTag::Compound(tag)) = data.child_tags.get_mut("entity") {
                tag.put_string("id", id);
            } else {
                let mut tag = NbtCompound::new();
                tag.put_string("id", id);
                data.put_compound("entity", tag);
            }
        }
        Self {
            position,
            delay: AtomicI32::new(delay),
            max_delay,
            min_delay,
            spawn_count,
            spawn_range,
            max_nearby_entities,
            required_player_range,
            entity_type: AtomicCell::new(entity_type),
            next: arc_swap::ArcSwapOption::from(next.map(Arc::new)),
            potentials: nbt.get_list("SpawnPotentials").unwrap_or_default().to_vec(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::GameMode;
    use pumpkin_world::chunk::ChunkData;

    #[test]
    fn legacy_spawner_preserves_selected_entity_and_rules() {
        let mut tag = NbtCompound::new();
        tag.put_string("EntityId", "zombie".into());
        let mut data = NbtCompound::new();
        for with_rules in [false, true] {
            if with_rules {
                data.put_compound("custom_spawn_rules", NbtCompound::new());
            }
            tag.put_compound("SpawnData", data.clone());
            let mut saved = NbtCompound::new();
            MobSpawnerBlockEntity::from_nbt(&tag, BlockPos::ZERO).write_spawner_nbt(&mut saved);
            let reloaded = MobSpawnerBlockEntity::from_nbt(&saved, BlockPos::ZERO);
            assert_eq!(reloaded.entity_type.load(), Some(&EntityType::ZOMBIE));
            assert_eq!(
                saved
                    .get_compound("SpawnData")
                    .and_then(|entry| entry.get_compound("custom_spawn_rules")),
                data.get_compound("custom_spawn_rules")
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawner_selects_empty_data_and_detects_a_change_at_equal_delay()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut entity = NbtCompound::new();
        entity.put_string("id", "minecraft:pig".into());
        let mut data = NbtCompound::new();
        data.put_compound("entity", entity);
        let mut potential = NbtCompound::new();
        potential.put_compound("data", data);
        potential.put_int("weight", 1);
        let mut tag = NbtCompound::new();
        tag.put_compound("SpawnData", NbtCompound::new());
        tag.put_list("SpawnPotentials", vec![NbtTag::Compound(potential)]);
        let spawner = MobSpawnerBlockEntity::from_nbt(&tag, BlockPos::ZERO);
        spawner.ensure_selected(&world);
        assert_eq!(spawner.entity_type.load(), Some(&EntityType::PIG));
        assert!(spawner.delay_changed(&tag));
        spawner.write_spawner_nbt(&mut tag);
        assert!(!spawner.delay_changed(&tag));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawner_delay_rejects_an_overflowing_rng_bound()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let delay = AtomicI32::new(0);
        reset_spawner_delay(&world, &delay, i32::MIN, i32::MAX, || {});
        assert_eq!(delay.load(Ordering::Relaxed), i32::MIN);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_egg_preserves_selected_spawner_data() -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::registry::BlockActionResult;
        use pumpkin_data::{Block, BlockDirection, item::Item, item_stack::ItemStack};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 64, 8, Block::SPAWNER.default_state.id);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk);
        let player = server
            .spawn_simulated_player(
                &world,
                "SpawnerTest",
                pos.to_centered_f64(),
                GameMode::Survival,
            )
            .await?;

        let mut entity = NbtCompound::new();
        entity.put_string("id", "minecraft:slime".into());
        entity.put_int("Size", 2);
        let mut data = NbtCompound::new();
        data.put_compound("entity", entity.clone());
        data.put_compound("custom_spawn_rules", NbtCompound::new());
        let mut equipment = NbtCompound::new();
        equipment.put_string("loot_table", "minecraft:empty".into());
        data.put_compound("equipment", equipment);
        let mut potential = NbtCompound::new();
        potential.put_int("weight", 1);
        potential.put_compound("data", data.clone());
        let mut tag = NbtCompound::new();
        tag.put_list("SpawnPotentials", vec![NbtTag::Compound(potential)]);
        for selected in [false, true] {
            if selected {
                entity.put_int("Size", 3);
                data.put_compound("entity", entity.clone());
                tag.put_compound("SpawnData", data.clone());
            }
            let spawner = Arc::new(MobSpawnerBlockEntity::from_nbt(&tag, pos));
            world.add_block_entity(spawner.clone());
            let mut egg = ItemStack::new(1, &Item::MAGMA_CUBE_SPAWN_EGG);
            let result = server.item_registry.use_on_block(
                &mut egg,
                player.player(),
                pos,
                BlockDirection::Up,
                Vector3::default(),
                &Block::SPAWNER,
                &server,
            );
            assert!(matches!(result, BlockActionResult::Success));
            assert!(egg.is_empty());
            let mut saved = NbtCompound::new();
            spawner.write_nbt(&mut saved);
            let mut expected = data.clone();
            let mut replacement = entity.clone();
            replacement.put_string("id", "minecraft:magma_cube".into());
            expected.put_compound("entity", replacement);
            assert_eq!(saved.get_compound("SpawnData"), Some(&expected));
            assert_eq!(
                saved.get_list("SpawnPotentials"),
                tag.get_list("SpawnPotentials")
            );
            assert_eq!(spawner.entity_type.load(), Some(&EntityType::MAGMA_CUBE));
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
