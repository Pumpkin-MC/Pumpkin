use rustc_hash::FxHashSet;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use pumpkin_data::block_properties::{Facing, TrialSpawnerLikeProperties, TrialSpawnerState};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::trial_spawner::TrialSpawnerKey;
use pumpkin_data::world::WorldEvent;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::Difficulty;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::io::Dirtiable;
use rand::RngExt;
use rand::seq::IndexedRandom;
use uuid::Uuid;

use super::{BlockEntity, BlockEntityChanges, spawn_data::SpawnData};
use crate::block::blocks::redstone::dispenser::DispenserBlock;
use crate::entity::{EntityBase, living::LivingEntity};
use crate::world::{World, game_event::GameEventContext};

/// Flame particle type used by trial spawners for world events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialSpawnerFlameParticle {
    Normal = 0,
    Ominous = 1,
}

impl TrialSpawnerFlameParticle {
    #[must_use]
    pub const fn encode(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub const fn decode(data: i32) -> Self {
        if data == 1 {
            Self::Ominous
        } else {
            Self::Normal
        }
    }
}

/// Player detector strategies for the trial spawner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlayerDetector {
    #[default]
    NoCreativePlayers,
    Sheep,
}

impl PlayerDetector {
    #[must_use]
    pub fn detect(&self, world: &World, spawner_pos: BlockPos, range: i32) -> Vec<Uuid> {
        self.detect_players(world, spawner_pos, range, false)
    }

    fn detect_players(
        self,
        world: &World,
        spawner_pos: BlockPos,
        range: i32,
        require_line_of_sight: bool,
    ) -> Vec<Uuid> {
        let center = spawner_pos.to_centered_f64();
        let max_dist_sq = f64::from(range).powi(2);
        let can_see_spawner = |eye_pos| {
            !require_line_of_sight || TrialSpawner::in_line_of_sight(world, center, eye_pos)
        };

        match self {
            Self::NoCreativePlayers => {
                let players = world.players.load();
                players
                    .iter()
                    .filter_map(|player| {
                        let mode = player.gamemode.load();
                        if mode == pumpkin_util::GameMode::Creative
                            || mode == pumpkin_util::GameMode::Spectator
                        {
                            return None;
                        }
                        let ent = player.get_entity();
                        let pos = ent.block_pos.load().to_f64();
                        (pos.squared_distance_to_vec(&spawner_pos.to_f64()) < max_dist_sq
                            && can_see_spawner(player.eye_position()))
                        .then_some(player.gameprofile.id)
                    })
                    .collect()
            }
            Self::Sheep => {
                let entities = world.entities.load();
                entities
                    .iter()
                    .filter_map(|e| {
                        let ent = e.get_entity();
                        (ent.entity_type.id == EntityType::SHEEP.id
                            && ent.is_alive()
                            && ent.pos.load().squared_distance_to_vec(&center) <= max_dist_sq
                            && can_see_spawner(e.get_eye_pos()))
                        .then_some(ent.entity_uuid)
                    })
                    .collect()
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct WeightedSpawnData {
    pub(crate) data: SpawnData,
    pub weight: i32,
}

#[derive(Clone, Debug)]
pub struct WeightedLootTable {
    pub data: String,
    pub weight: i32,
}

/// Trial spawner configuration for a mode (normal or ominous).
#[derive(Clone, Debug)]
pub struct TrialSpawnerConfig {
    registry_key: Option<String>,
    pub spawn_range: i32,
    pub total_mobs: f32,
    pub simultaneous_mobs: f32,
    pub total_mobs_added_per_player: f32,
    pub simultaneous_mobs_added_per_player: f32,
    pub ticks_between_spawn: i32,
    pub spawn_potentials: Vec<WeightedSpawnData>,
    pub loot_tables_to_eject: Vec<WeightedLootTable>,
    pub items_to_drop_when_ominous: Option<String>,
}

impl Default for TrialSpawnerConfig {
    fn default() -> Self {
        Self {
            registry_key: None,
            spawn_range: 4,
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ticks_between_spawn: 40,
            spawn_potentials: Vec::new(),
            loot_tables_to_eject: [
                "minecraft:spawners/trial_chamber/consumables",
                "minecraft:spawners/trial_chamber/key",
            ]
            .into_iter()
            .map(|key| WeightedLootTable {
                data: key.to_owned(),
                weight: 1,
            })
            .collect(),
            items_to_drop_when_ominous: Some(Self::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS.to_owned()),
        }
    }
}

impl From<&pumpkin_data::trial_spawner::TrialSpawnerConfigData> for TrialSpawnerConfig {
    fn from(data: &pumpkin_data::trial_spawner::TrialSpawnerConfigData) -> Self {
        let spawn_potentials = data
            .spawn_potentials
            .iter()
            .map(|sp| {
                let equipment = sp.equipment_loot_table.map(|loot_table| {
                    let mut cmp = NbtCompound::new();
                    cmp.put_string("loot_table", loot_table.to_string());
                    if let Some(chances) = sp.equipment_slot_drop_chances {
                        cmp.put_float("slot_drop_chances", chances);
                    }
                    cmp
                });
                let mut entity = NbtCompound::new();
                entity.put_string("id", sp.entity_id.to_string());
                if let Some(size) = sp.size {
                    entity.put_int("Size", size);
                }
                if let Some(baby) = sp.is_baby {
                    entity.put_byte("IsBaby", baby);
                }
                let mut tag = NbtCompound::new();
                tag.put_compound("entity", entity);
                if let Some(table) = equipment {
                    tag.put_compound("equipment", table);
                }
                WeightedSpawnData {
                    data: SpawnData::from_nbt(&tag).unwrap_or_default(),
                    weight: sp.weight,
                }
            })
            .collect();

        let loot_tables_to_eject: Vec<_> = data
            .loot_tables_to_eject
            .iter()
            .map(|lt| WeightedLootTable {
                data: lt.loot_table.to_string(),
                weight: lt.weight,
            })
            .collect();

        Self {
            registry_key: None,
            spawn_range: data.spawn_range,
            total_mobs: data.total_mobs,
            simultaneous_mobs: data.simultaneous_mobs,
            total_mobs_added_per_player: data.total_mobs_added_per_player,
            simultaneous_mobs_added_per_player: data.simultaneous_mobs_added_per_player,
            ticks_between_spawn: data.ticks_between_spawn,
            spawn_potentials,
            loot_tables_to_eject: if loot_tables_to_eject.is_empty() {
                Self::default().loot_tables_to_eject
            } else {
                loot_tables_to_eject
            },
            items_to_drop_when_ominous: Some(
                data.items_to_drop_when_ominous
                    .unwrap_or(Self::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS)
                    .to_owned(),
            ),
        }
    }
}

impl TrialSpawnerConfig {
    pub const DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS: &'static str =
        "minecraft:spawners/trial_chamber/items_to_drop_when_ominous";
    pub const TICKS_BETWEEN_ITEM_SPAWNERS: i64 = 160;

    fn from_registry(key: &str, mode: &str) -> Self {
        let key = TrialSpawnerKey::from_name(key).map_or_else(
            || {
                if key.contains(':') {
                    key.to_owned()
                } else {
                    format!("minecraft:{key}")
                }
            },
            |pair| format!("minecraft:{}/{mode}", pair.name()),
        );
        let mut config = pumpkin_data::trial_spawner::get_trial_spawner_config(&key)
            .map(Self::from)
            .unwrap_or_default();
        config.registry_key = Some(key);
        config
    }

    fn resolve_datapack(&mut self, world: &World) {
        let Some(key) = self.registry_key.as_deref() else {
            return;
        };
        let Some(bytes) = world
            .server
            .upgrade()
            .and_then(|server| {
                server
                    .datapack_manager
                    .get_custom_registry_entry("minecraft:trial_spawner", key)
            })
            .and_then(|entry| entry.data)
        else {
            return;
        };
        let mut cursor = std::io::Cursor::new(&bytes[..]);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        if let Ok(nbt) = pumpkin_nbt::Nbt::read_unnamed(&mut reader) {
            let mut config = Self::from_nbt(&nbt.root_tag);
            config.registry_key = self.registry_key.take();
            *self = config;
        }
    }

    #[must_use]
    pub fn calculate_target_total_mobs(&self, player_count: usize) -> i32 {
        let additional = player_count.saturating_sub(1) as f32 * self.total_mobs_added_per_player;
        (self.total_mobs + additional).floor() as i32
    }

    #[must_use]
    pub fn calculate_target_simultaneous_mobs(&self, player_count: usize) -> i32 {
        let additional =
            player_count.saturating_sub(1) as f32 * self.simultaneous_mobs_added_per_player;
        (self.simultaneous_mobs + additional).floor() as i32
    }

    #[must_use]
    fn pick_spawn_data(&self) -> Option<SpawnData> {
        self.spawn_potentials
            .choose_weighted(&mut rand::rng(), |p| p.weight)
            .ok()
            .map(|p| p.data.clone())
    }

    #[must_use]
    pub fn pick_loot_table(&self) -> Option<String> {
        self.loot_tables_to_eject
            .choose_weighted(&mut rand::rng(), |p| p.weight)
            .ok()
            .map(|p| p.data.clone())
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut cfg = Self::default();
        if let Some(range) = nbt
            .get_numeric_int("spawn_range")
            .filter(|n| (1..=128).contains(n))
        {
            cfg.spawn_range = range;
        }
        for (key, field) in [
            ("total_mobs", &mut cfg.total_mobs),
            ("simultaneous_mobs", &mut cfg.simultaneous_mobs),
            (
                "total_mobs_added_per_player",
                &mut cfg.total_mobs_added_per_player,
            ),
            (
                "simultaneous_mobs_added_per_player",
                &mut cfg.simultaneous_mobs_added_per_player,
            ),
        ] {
            if let Some(value) = nbt
                .get_numeric_float(key)
                .filter(|v| v.is_finite() && *v >= 0.0)
            {
                *field = value;
            }
        }
        if let Some(ticks) = nbt
            .get_numeric_int("ticks_between_spawn")
            .filter(|n| *n >= 0)
        {
            cfg.ticks_between_spawn = ticks;
        }

        if let Some(list) = nbt.get_list("spawn_potentials") {
            let potentials: Vec<WeightedSpawnData> = list
                .iter()
                .filter_map(|tag| {
                    let compound = tag.extract_compound()?;
                    let data_compound = compound.get_compound("data")?;
                    let weight = compound.get_numeric_int("weight").filter(|n| *n >= 0)?;
                    Some(WeightedSpawnData {
                        data: SpawnData::from_nbt(data_compound)?,
                        weight,
                    })
                })
                .collect();
            if !potentials.is_empty() {
                cfg.spawn_potentials = potentials;
            }
        }

        if let Some(list) = nbt.get_list("loot_tables_to_eject") {
            cfg.loot_tables_to_eject = list
                .iter()
                .filter_map(|tag| {
                    let compound = tag.extract_compound()?;
                    let data = compound.get_string("data")?.to_string();
                    let weight = compound.get_numeric_int("weight").filter(|n| *n >= 0)?;
                    Some(WeightedLootTable { data, weight })
                })
                .collect();
        }

        if let Some(drop) = nbt.get_string("items_to_drop_when_ominous") {
            cfg.items_to_drop_when_ominous = Some(drop.to_string());
        }

        cfg
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("spawn_range", self.spawn_range);
        nbt.put_float("total_mobs", self.total_mobs);
        nbt.put_float("simultaneous_mobs", self.simultaneous_mobs);
        nbt.put_float(
            "total_mobs_added_per_player",
            self.total_mobs_added_per_player,
        );
        nbt.put_float(
            "simultaneous_mobs_added_per_player",
            self.simultaneous_mobs_added_per_player,
        );
        nbt.put_int("ticks_between_spawn", self.ticks_between_spawn);

        let mut potentials_list = Vec::new();
        for pot in &self.spawn_potentials {
            let mut pot_cmp = NbtCompound::new();
            pot_cmp.put_int("weight", pot.weight);
            pot_cmp.put_compound("data", pot.data.to_nbt());
            potentials_list.push(NbtTag::Compound(pot_cmp));
        }
        nbt.put("spawn_potentials", NbtTag::List(potentials_list));

        let mut loot_list = Vec::new();
        for loot in &self.loot_tables_to_eject {
            let mut loot_cmp = NbtCompound::new();
            loot_cmp.put_string("data", loot.data.clone());
            loot_cmp.put_int("weight", loot.weight);
            loot_list.push(NbtTag::Compound(loot_cmp));
        }
        nbt.put("loot_tables_to_eject", NbtTag::List(loot_list));

        if let Some(drop) = &self.items_to_drop_when_ominous {
            nbt.put_string("items_to_drop_when_ominous", drop.clone());
        }
    }
}

/// Combined normal and ominous configuration with shared range and cooldown parameters.
#[derive(Clone, Debug)]
pub struct TrialSpawnerFullConfig {
    pub normal: TrialSpawnerConfig,
    pub ominous: TrialSpawnerConfig,
    pub target_cooldown_length: i64,
    pub required_player_range: i32,
}

impl Default for TrialSpawnerFullConfig {
    fn default() -> Self {
        Self {
            normal: TrialSpawnerConfig::default(),
            ominous: TrialSpawnerConfig::default(),
            target_cooldown_length: TrialSpawner::DEFAULT_TARGET_COOLDOWN_LENGTH,
            required_player_range: TrialSpawner::DEFAULT_PLAYER_SCAN_RANGE,
        }
    }
}

impl TrialSpawnerFullConfig {
    #[must_use]
    pub fn from_key(key: &pumpkin_data::trial_spawner::TrialSpawnerKey) -> Self {
        Self {
            normal: TrialSpawnerConfig::from_registry(key.name(), "normal"),
            ominous: TrialSpawnerConfig::from_registry(key.name(), "ominous"),
            target_cooldown_length: TrialSpawner::DEFAULT_TARGET_COOLDOWN_LENGTH,
            required_player_range: TrialSpawner::DEFAULT_PLAYER_SCAN_RANGE,
        }
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        if let Some(key_str) = nbt.get_string("key").or_else(|| nbt.get_string("config"))
            && let Some(trial_key) = TrialSpawnerKey::from_name(key_str)
        {
            return Self::from_key(&trial_key);
        }

        let read_config = |field, mode| {
            nbt.get_string(field).map_or_else(
                || {
                    nbt.get_compound(field)
                        .map(TrialSpawnerConfig::from_nbt)
                        .unwrap_or_default()
                },
                |key| TrialSpawnerConfig::from_registry(key, mode),
            )
        };
        let normal = read_config("normal_config", "normal");
        let ominous = read_config("ominous_config", "ominous");

        let target_cooldown_length = nbt
            .get_numeric_int("target_cooldown_length")
            .filter(|n| *n >= 0)
            .map_or(TrialSpawner::DEFAULT_TARGET_COOLDOWN_LENGTH, i64::from);

        let required_player_range = nbt
            .get_numeric_int("required_player_range")
            .filter(|n| (1..=128).contains(n))
            .unwrap_or(TrialSpawner::DEFAULT_PLAYER_SCAN_RANGE);

        Self {
            normal,
            ominous,
            target_cooldown_length,
            required_player_range,
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        for (name, config) in [
            ("normal_config", &self.normal),
            ("ominous_config", &self.ominous),
        ] {
            if let Some(key) = &config.registry_key {
                nbt.put_string(name, key.clone());
            } else {
                let mut tag = NbtCompound::new();
                config.write_nbt(&mut tag);
                nbt.put_compound(name, tag);
            }
        }

        nbt.put_int("target_cooldown_length", self.target_cooldown_length as i32);
        nbt.put_int("required_player_range", self.required_player_range);
    }
}

#[derive(Clone, Default)]
struct DispensingCache(Option<Vec<(ItemStack, i32)>>);

impl std::fmt::Debug for DispensingCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("DispensingCache")
            .field(&self.0.as_ref().map(Vec::len))
            .finish()
    }
}

/// Dynamic state data tracking current progress of a trial spawner.
#[derive(Clone, Debug, Default)]
pub struct TrialSpawnerStateData {
    pub registered_players: FxHashSet<Uuid>,
    pub current_mobs: FxHashSet<Uuid>,
    pub cooldown_ends_at: i64,
    pub next_mob_spawns_at: i64,
    pub total_mobs_spawned: i32,
    pub(crate) next_spawn_data: Option<SpawnData>,
    pub ejecting_loot_table: Option<String>,
    dispensing: DispensingCache,
}

impl TrialSpawnerStateData {
    pub fn reset(&mut self) {
        self.current_mobs.clear();
        self.next_spawn_data = None;
        self.reset_statistics();
    }

    fn reset_statistics(&mut self) {
        self.registered_players.clear();
        self.total_mobs_spawned = 0;
        self.next_mob_spawns_at = 0;
        self.cooldown_ends_at = 0;
    }

    pub fn get_dispensing_items(
        &mut self,
        world: &Arc<World>,
        config: &TrialSpawnerConfig,
        pos: BlockPos,
    ) -> &[(ItemStack, i32)] {
        if self.dispensing.0.is_none() {
            let key = config
                .items_to_drop_when_ominous
                .as_deref()
                .unwrap_or(TrialSpawnerConfig::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS);
            let mut entries = Vec::new();
            if let Some(loot_table) = world.get_loot_table(key) {
                let low_res = BlockPos::new(
                    (pos.0.x as f32 / 30.0).floor() as i32,
                    (pos.0.y as f32 / 20.0).floor() as i32,
                    (pos.0.z as f32 / 30.0).floor() as i32,
                );
                let seed = (world.level.seed.0 as i64).wrapping_add(low_res.as_long());
                let drops = loot_table.generate_loot_with_context(
                    seed,
                    &crate::world::loot::LootContextParameters {
                        world: Some(world),
                        ..Default::default()
                    },
                );
                for drop in drops {
                    if !drop.is_empty() {
                        let weight = i32::from(drop.item_count).max(1);
                        entries.push((drop.copy_with_count(1), weight));
                    }
                }
            }
            if !entries.is_empty() {
                self.dispensing.0 = Some(entries);
            }
        }
        self.dispensing.0.as_deref().unwrap_or(&[])
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut data = Self::default();

        let read_uuid_list = |name: &str| -> FxHashSet<Uuid> {
            nbt.get_list(name)
                .unwrap_or_default()
                .iter()
                .filter_map(|tag| {
                    tag.extract_uuid()
                        .or_else(|| Uuid::parse_str(tag.extract_string()?).ok())
                })
                .collect()
        };
        data.registered_players = read_uuid_list("registered_players");
        data.current_mobs = read_uuid_list("current_mobs");
        let time = |key| {
            nbt.get_long(key)
                .or_else(|| nbt.get_numeric_double(key).map(|v| v as i64))
                .unwrap_or_default()
        };
        data.cooldown_ends_at = time("cooldown_ends_at");
        data.next_mob_spawns_at = time("next_mob_spawns_at");
        data.total_mobs_spawned = nbt
            .get_numeric_int("total_mobs_spawned")
            .unwrap_or_default()
            .max(0);
        data.next_spawn_data = nbt.get_compound("spawn_data").and_then(SpawnData::from_nbt);

        if let Some(loot) = nbt.get_string("ejecting_loot_table") {
            data.ejecting_loot_table = Some(loot.to_string());
        }

        data
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        for (key, set) in [
            ("registered_players", &self.registered_players),
            ("current_mobs", &self.current_mobs),
        ] {
            if !set.is_empty() {
                nbt.put_list(key, set.iter().copied().map(NbtTag::uuid).collect());
            }
        }
        nbt.put_long("cooldown_ends_at", self.cooldown_ends_at);
        nbt.put_long("next_mob_spawns_at", self.next_mob_spawns_at);
        nbt.put_int("total_mobs_spawned", self.total_mobs_spawned);

        if let Some(spawn_data) = &self.next_spawn_data {
            nbt.put_compound("spawn_data", spawn_data.to_nbt());
        }

        if let Some(loot) = &self.ejecting_loot_table {
            nbt.put_string("ejecting_loot_table", loot.clone());
        }
    }
}

/// Core Trial Spawner engine and state machine logic.
#[derive(Default)]
pub struct TrialSpawner {
    pub data: TrialSpawnerStateData,
    pub config: TrialSpawnerFullConfig,
    pub player_detector: PlayerDetector,
    pub override_peaceful_and_mob_spawn_rule: bool,
    pub is_ominous: bool,
}

pub(crate) struct TrialSpawnerSpawn {
    pub(crate) entity: Arc<dyn EntityBase>,
    position: BlockPos,
}

impl TrialSpawner {
    const DELAY_BEFORE_EJECT_AFTER_KILLING_LAST_MOB: f32 = 40.0;
    const TIME_BETWEEN_EACH_EJECTION: f32 = 30.0;
    const DELAY_BETWEEN_PLAYER_SCANS: i64 = 20;
    const TRIAL_OMEN_PER_BAD_OMEN_LEVEL: i32 = 18000;
    pub const DETECT_PLAYER_SPAWN_BUFFER: i64 = 40;
    pub const DEFAULT_TARGET_COOLDOWN_LENGTH: i64 = 36000;
    pub const DEFAULT_PLAYER_SCAN_RANGE: i32 = 14;
    pub const MAX_MOB_TRACKING_DISTANCE: f64 = 47.0;
    pub const MAX_MOB_TRACKING_DISTANCE_SQR: f64 =
        Self::MAX_MOB_TRACKING_DISTANCE * Self::MAX_MOB_TRACKING_DISTANCE;
    pub const SPAWNING_AMBIENT_SOUND_CHANCE: f32 = 0.02;

    #[must_use]
    pub fn new(config: TrialSpawnerFullConfig, player_detector: PlayerDetector) -> Self {
        Self {
            data: TrialSpawnerStateData::default(),
            config,
            player_detector,
            override_peaceful_and_mob_spawn_rule: false,
            is_ominous: false,
        }
    }

    #[must_use]
    pub const fn active_config(&self) -> &TrialSpawnerConfig {
        if self.is_ominous {
            &self.config.ominous
        } else {
            &self.config.normal
        }
    }

    #[must_use]
    pub const fn normal_config(&self) -> &TrialSpawnerConfig {
        &self.config.normal
    }

    #[must_use]
    pub const fn ominous_config(&self) -> &TrialSpawnerConfig {
        &self.config.ominous
    }

    pub fn load(&mut self, nbt: &NbtCompound) {
        if let Some(spawner_data_cmp) = nbt.get_compound("spawner_data") {
            self.data = TrialSpawnerStateData::from_nbt(spawner_data_cmp);
        } else {
            self.data = TrialSpawnerStateData::from_nbt(nbt);
        }
        self.config = TrialSpawnerFullConfig::from_nbt(nbt);
    }

    pub fn store(&self, nbt: &mut NbtCompound) {
        self.config.write_nbt(nbt);
        self.data.write_nbt(nbt);
    }

    pub fn apply_ominous(&mut self, world: &Arc<World>, spawner_pos: BlockPos) {
        self.set_ominous(world, spawner_pos, true);
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerBecomeOminous,
            spawner_pos,
            1,
        );
        self.is_ominous = true;
        let game_time = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_gametime();

        for &id in &self.data.current_mobs {
            if let Some(entity) = world.get_entity_by_uuid(id) {
                let block_pos = entity.get_entity().block_pos.load();
                world.sync_world_event(
                    WorldEvent::ParticlesTrialSpawnerSpawnMobAt,
                    block_pos,
                    TrialSpawnerFlameParticle::Normal.encode(),
                );
                if let Some(mob) = entity.get_mob() {
                    mob.get_mob_entity().drop_preserved_equipment();
                }
                world.remove_entity(entity.as_ref());
            }
        }

        if !self.ominous_config().spawn_potentials.is_empty() {
            self.data.next_spawn_data = None;
        }
        self.data.current_mobs.clear();
        self.data.total_mobs_spawned = 0;
        self.data.next_mob_spawns_at =
            game_time + i64::from(self.ominous_config().ticks_between_spawn);
        Self::mark_updated(world, spawner_pos);
        self.data.cooldown_ends_at = game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
    }

    fn mark_updated(world: &World, pos: BlockPos) {
        // The chunk sender reads the saved snapshot, not the live update packet.
        if let Some(entity) = world.get_live_block_entity(&pos)
            && let Some(trial) = entity.as_any().downcast_ref::<TrialSpawnerBlockEntity>()
        {
            trial.changes.mark_unsaved();
        }
        world
            .level
            .read_chunk_sync(&pos.chunk_position(), |chunk| chunk.mark_dirty(true));
        world.register_block_change(pos, world.get_block_state_id(&pos));
    }

    fn next_spawn_data(&mut self, world: &World, pos: BlockPos) -> &SpawnData {
        let config = if self.is_ominous {
            &self.config.ominous
        } else {
            &self.config.normal
        };
        self.data.next_spawn_data.get_or_insert_with(|| {
            Self::mark_updated(world, pos);
            config.pick_spawn_data().unwrap_or_default()
        })
    }

    fn try_detect_players(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        state: TrialSpawnerState,
        game_time: i64,
    ) {
        if spawner_pos.as_long().wrapping_add(game_time) % Self::DELAY_BETWEEN_PLAYER_SCANS != 0
            || (state == TrialSpawnerState::Cooldown && self.is_ominous)
        {
            return;
        }

        let range = self.config.required_player_range;
        let visible_players = self
            .player_detector
            .detect_players(world, spawner_pos, range, true);
        let mut became_ominous = false;

        if !self.is_ominous {
            let mut ominous_player = None;
            for &uuid in &visible_players {
                if let Some(player) = world.get_player_by_uuid(uuid) {
                    if player.has_effect(&StatusEffect::TRIAL_OMEN) {
                        ominous_player = Some((player, false));
                        break;
                    }
                    if player.has_effect(&StatusEffect::BAD_OMEN) {
                        ominous_player = Some((player, true));
                    }
                }
            }

            if let Some((player, has_bad_omen)) = ominous_player {
                if has_bad_omen && let Some(bad_omen) = player.get_effect(&StatusEffect::BAD_OMEN) {
                    let amplifier = i32::from(bad_omen.amplifier) + 1;
                    let duration = Self::TRIAL_OMEN_PER_BAD_OMEN_LEVEL * amplifier;
                    player.remove_effect(&StatusEffect::BAD_OMEN);
                    player.add_effect(Effect {
                        effect_type: &StatusEffect::TRIAL_OMEN,
                        duration,
                        amplifier: 0,
                        ambient: false,
                        show_particles: true,
                        show_icon: true,
                        blend: true,
                    });
                }
                let eye_pos = player.eye_position();
                let eye_block_pos = BlockPos::floored(eye_pos.x, eye_pos.y, eye_pos.z);
                world.sync_world_event(
                    WorldEvent::ParticlesTrialSpawnerBecomeOminous,
                    eye_block_pos,
                    0,
                );
                self.apply_ominous(world, spawner_pos);
                became_ominous = true;
            }
        }

        if state == TrialSpawnerState::Cooldown && !became_ominous {
            return;
        }

        let detected = if self.data.registered_players.is_empty() {
            visible_players
        } else {
            self.player_detector.detect(world, spawner_pos, range)
        };
        let previous_count = self.data.registered_players.len();
        for uuid in detected {
            self.data.registered_players.insert(uuid);
        }
        let player_count = self.data.registered_players.len();
        if player_count > previous_count {
            self.data.next_mob_spawns_at = self
                .data
                .next_mob_spawns_at
                .max(game_time + Self::DETECT_PLAYER_SPAWN_BUFFER);
            if !became_ominous {
                let event = if self.is_ominous {
                    WorldEvent::ParticlesTrialSpawnerDetectPlayerOminous
                } else {
                    WorldEvent::ParticlesTrialSpawnerDetectPlayer
                };
                world.sync_world_event(event, spawner_pos, player_count as i32);
            }
        }
    }

    pub fn remove_ominous(&mut self, world: &Arc<World>, spawner_pos: BlockPos) {
        self.set_ominous(world, spawner_pos, false);
        self.is_ominous = false;
    }

    #[must_use]
    pub const fn is_ominous(&self) -> bool {
        self.is_ominous
    }

    #[must_use]
    pub const fn target_cooldown_length(&self) -> i64 {
        self.config.target_cooldown_length
    }

    #[must_use]
    pub const fn required_player_range(&self) -> i32 {
        self.config.required_player_range
    }

    pub fn get_state(&self, world: &World, spawner_pos: BlockPos) -> TrialSpawnerState {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = block_id.to_block();
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            TrialSpawnerLikeProperties::from_state_id(block_id).trial_spawner_state
        } else {
            TrialSpawnerState::Inactive
        }
    }

    pub fn set_state(&self, world: &Arc<World>, spawner_pos: BlockPos, state: TrialSpawnerState) {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = block_id.to_block();
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            let mut props = TrialSpawnerLikeProperties::from_state_id(block_id);
            if props.trial_spawner_state != state {
                props.trial_spawner_state = state;
                world.set_block_state(
                    &spawner_pos,
                    props.to_state_id(block),
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            }
        }
    }

    pub fn set_ominous(&self, world: &Arc<World>, spawner_pos: BlockPos, ominous: bool) {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = block_id.to_block();
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            let mut props = TrialSpawnerLikeProperties::from_state_id(block_id);
            if props.ominous != ominous {
                props.ominous = ominous;
                world.set_block_state(
                    &spawner_pos,
                    props.to_state_id(block),
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            }
        }
    }

    #[must_use]
    pub fn can_spawn_in_level(&self, world: &World) -> bool {
        let level_info = world.level_info.load();
        if !level_info.game_rules.spawner_blocks_work {
            return false;
        }
        if self.override_peaceful_and_mob_spawn_rule {
            return true;
        }
        if level_info.difficulty == Difficulty::Peaceful {
            return false;
        }
        level_info.game_rules.spawn_mobs
    }

    pub(crate) fn spawn_mob(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) -> Option<TrialSpawnerSpawn> {
        let spawn_range = self.active_config().spawn_range;
        let data = self.next_spawn_data(world, spawner_pos);
        let entity_type = data.entity_type()?;
        let entity_nbt = &data.entity;
        let mut rng = rand::rng();
        let spawn_pos =
            super::mob_spawner::spawn_position(Some(entity_nbt), spawner_pos, spawn_range);
        let spawn_block_pos = BlockPos::floored_v(spawn_pos);
        if !Self::can_spawn_at(
            world,
            spawner_pos,
            spawn_pos,
            spawn_block_pos,
            entity_type,
            data,
        ) {
            return None;
        }

        let entity =
            super::spawn_data::load_spawner_entity(entity_type, spawn_pos, entity_nbt, world)?;
        let entities = crate::entity::r#type::self_and_passengers(&entity);
        for loaded in &entities {
            let base = loaded.get_entity();
            base.set_pos(spawn_pos);
            base.set_rotation(rng.random::<f32>() * 360.0, 0.0);
        }

        if entity
            .get_mob()
            .is_some_and(|mob| !mob.check_spawn_obstruction(world.as_ref()))
        {
            return None;
        }

        if world.cancelled_by_plugin(|| {
            crate::plugin::api::events::entity::trial_spawner_spawn::TrialSpawnerSpawnEvent::new(
                entity.get_entity().entity_id,
                spawner_pos,
            )
        }) {
            self.delay_cancelled_spawn(world, spawner_pos);
            return None;
        }

        if let Some(mob) = entity.get_mob() {
            if entity_nbt.child_tags.len() == 1 {
                crate::entity::mob::spawn::finalize_spawn(
                    &entity,
                    world,
                    crate::entity::mob::spawn::EntitySpawnReason::TrialSpawner,
                    None,
                );
            }
            mob.get_mob_entity().set_persistence_required();
            if let Some(equipment) = &data.equipment {
                equipment.equip(world, entity.as_ref());
            }
        }

        if !super::mob_spawner::spawn_with_passengers(world, &entities) {
            // A duplicate UUID is an ordinary failed attempt, not a plugin veto.
            if !entities.iter().any(|e| {
                world
                    .get_entity_by_uuid(e.get_entity().entity_uuid)
                    .is_some()
            }) {
                self.delay_cancelled_spawn(world, spawner_pos);
            }
            return None;
        }

        let flame_data = i32::from(self.is_ominous);
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerSpawn,
            spawner_pos,
            flame_data,
        );
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerSpawnMobAt,
            spawn_block_pos,
            flame_data,
        );
        Some(TrialSpawnerSpawn {
            entity,
            position: spawn_block_pos,
        })
    }

    fn can_spawn_at(
        world: &World,
        spawner_pos: BlockPos,
        spawn_pos: Vector3<f64>,
        spawn_block_pos: BlockPos,
        entity_type: &'static EntityType,
        data: &SpawnData,
    ) -> bool {
        if !World::is_valid(spawn_block_pos) || !world.is_loaded(&spawn_block_pos) {
            return false;
        }
        let spawn_box = entity_type.get_spawn_bounding_box(spawn_pos.x, spawn_pos.y, spawn_pos.z);
        // Include the overhanging shapes scanned by World::no_block_collision.
        let min = spawn_box.min_block_pos().0;
        let max = spawn_box.max_block_pos().0;
        if !world.has_chunks_at(min.x - 1, min.z - 1, max.x + 1, max.z + 1)
            || !world.no_block_collision(spawn_box)
            || !world.no_entity_collision(None, spawn_box)
            || !Self::in_line_of_sight(world, spawner_pos.to_centered_f64(), spawn_pos)
            || !crate::entity::r#type::check_spawn_rules(
                entity_type,
                world,
                &spawn_block_pos,
                world.is_thundering(),
                crate::entity::mob::spawn::EntitySpawnReason::TrialSpawner,
            )
        {
            return false;
        }

        data.custom_spawn_rules
            .as_ref()
            .is_none_or(|rules| rules.is_valid_position(world, &spawn_block_pos))
    }

    fn delay_cancelled_spawn(&mut self, world: &World, pos: BlockPos) {
        let now = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_gametime();
        let delay = i64::from(self.active_config().ticks_between_spawn);
        // Zero- and one-tick custom configurations must not flood plugin listeners.
        let delay = if delay > 1 {
            delay
        } else {
            Self::DELAY_BETWEEN_PLAYER_SCANS
        };
        self.data.next_mob_spawns_at = now.saturating_add(delay);
        Self::mark_updated(world, pos);
    }

    fn in_line_of_sight(world: &World, origin: Vector3<f64>, dest: Vector3<f64>) -> bool {
        // Unloaded blocks read as air. Check only chunks the ray actually crosses.
        let mut previous = None;
        if pumpkin_world::clip::traverse_blocks(dest, origin, |block| {
            let chunk = block.chunk_position();
            (previous.replace(chunk) != Some(chunk) && !world.level.is_chunk_loaded(&chunk))
                .then_some(())
        })
        .is_some()
        {
            return false;
        }
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            dest,
            origin,
            pumpkin_world::clip::ClipBlock::Visual,
            pumpkin_world::clip::ClipFluid::None,
        ));
        let origin_block = BlockPos::floored(origin.x, origin.y, origin.z);
        hit.is_miss || hit.block_pos == origin_block
    }

    fn spawn_ominous_item_spawner(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        game_time: i64,
    ) {
        let cooldown_ends_at = self.data.cooldown_ends_at;
        let dispensing = self
            .data
            .get_dispensing_items(world, &self.config.ominous, spawner_pos);
        let mut rng = rand::rng();
        let Ok((item, _)) = dispensing.choose_weighted(&mut rng, |(_, weight)| *weight) else {
            return;
        };
        if game_time < cooldown_ends_at {
            return;
        }
        let item_to_dispense = item.clone();

        let Some(pos) = self.calculate_position_to_spawn_spawner(world, spawner_pos) else {
            return;
        };

        let item_spawner = crate::entity::ominous_item_spawner::OminousItemSpawnerEntity::create(
            world.clone(),
            pos,
            item_to_dispense,
        );
        self.data.cooldown_ends_at = game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
        if !world.spawn_entity(item_spawner) {
            return;
        }

        let pitch = (rng.random::<f32>() - rng.random::<f32>()) * 0.2 + 1.0;
        let sound_pos = BlockPos::floored_v(pos).to_centered_f64();
        world.play_sound_fine(
            Sound::BlockTrialSpawnerSpawnItemBegin,
            SoundCategory::Blocks,
            &sound_pos,
            1.0,
            pitch,
        );
    }

    fn calculate_position_to_spawn_spawner(
        &self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) -> Option<Vector3<f64>> {
        let center = spawner_pos.to_centered_f64();
        let max_dist_sq = f64::from(self.config.required_player_range.pow(2));

        let nearby_players: Vec<(Vector3<f64>, f32)> = self
            .data
            .registered_players
            .iter()
            .filter_map(|&uuid| {
                let player = world.get_player_by_uuid(uuid)?;
                let mode = player.gamemode.load();
                if mode == pumpkin_util::GameMode::Creative
                    || mode == pumpkin_util::GameMode::Spectator
                {
                    return None;
                }
                let ent = player.get_entity();
                let pos = ent.pos.load();
                (player.living_entity.is_alive()
                    && pos.squared_distance_to_vec(&center) <= max_dist_sq)
                    .then_some((pos, ent.height()))
            })
            .collect();
        if nearby_players.is_empty() {
            return None;
        }

        let nearby_mobs: Vec<(Vector3<f64>, f32)> = self
            .data
            .current_mobs
            .iter()
            .filter_map(|&uuid| {
                let entity = world.get_entity_by_uuid(uuid)?;
                let ent = entity.get_entity();
                let pos = ent.pos.load();
                (Self::is_alive(entity.as_ref())
                    && pos.squared_distance_to_vec(&center) <= max_dist_sq)
                    .then_some((pos, ent.height()))
            })
            .collect();

        let mut rng = rand::rng();
        let eligible = if rng.random_bool(0.5) {
            &nearby_mobs
        } else {
            &nearby_players
        };
        if eligible.is_empty() {
            return None;
        }
        let (entity_pos, entity_height) = if eligible.len() == 1 {
            eligible[0]
        } else {
            eligible[rng.random_range(0..eligible.len())]
        };

        let try_spawn_pos = Vector3::new(
            entity_pos.x,
            entity_pos.y + f64::from(entity_height + 2.0 + rng.random_range(0..4) as f32),
            entity_pos.z,
        );
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            entity_pos,
            try_spawn_pos,
            pumpkin_world::clip::ClipBlock::Visual,
            pumpkin_world::clip::ClipFluid::None,
        ));
        let down = hit
            .block_pos
            .to_centered_f64()
            .sub(&Vector3::new(0.0, 1.0, 0.0));
        let block_pos_down = BlockPos::floored_v(down);
        world
            .get_block_state_if_loaded(&block_pos_down)?
            .collision_shapes
            .is_empty()
            .then_some(down)
    }

    pub fn eject_reward(
        &self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        ejecting_loot_table: Option<&str>,
    ) {
        let mut dropped_any = false;
        if let Some(key) = ejecting_loot_table
            && let Some(loot_table) = world.get_loot_table(key)
        {
            let seed = rand::random::<i64>();
            let items = loot_table.generate_loot_with_context(
                seed,
                &crate::world::loot::LootContextParameters {
                    world: Some(world),
                    ..Default::default()
                },
            );
            for stack in items {
                dropped_any |= DispenserBlock::spawn_item(
                    world,
                    stack,
                    2.0,
                    Facing::Up,
                    spawner_pos.to_centered_f64() + Vector3::new(0.0, 0.7, 0.0),
                    0,
                    |entity, stack| world.fire_item_spawn_event(entity, stack),
                );
            }
        }
        if dropped_any {
            world.sync_world_event(WorldEvent::AnimationTrialSpawnerEjectItem, spawner_pos, 0);
        }
    }

    fn is_alive(entity: &dyn EntityBase) -> bool {
        entity.get_entity().is_alive()
            && entity
                .get_living_entity()
                .is_none_or(LivingEntity::is_alive)
    }

    fn tick_server(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        is_ominous: bool,
    ) -> Option<TrialSpawnerSpawn> {
        self.is_ominous = is_ominous;
        let current_state = self.get_state(world, spawner_pos);

        let previous_spawn = self.data.next_mob_spawns_at;
        let previous_count = self.data.current_mobs.len();
        self.data.current_mobs.retain(|id| {
            world.get_entity_by_uuid(*id).is_some_and(|entity| {
                let ent = entity.get_entity();
                Self::is_alive(entity.as_ref())
                    && Arc::ptr_eq(&ent.world.load(), world)
                    && ent
                        .block_pos
                        .load()
                        .to_f64()
                        .squared_distance_to_vec(&spawner_pos.to_f64())
                        <= Self::MAX_MOB_TRACKING_DISTANCE_SQR
            })
        });
        if previous_count != self.data.current_mobs.len() {
            let game_time = world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .query_gametime();
            self.data.next_mob_spawns_at =
                game_time + i64::from(self.active_config().ticks_between_spawn);
        }

        let mut spawned = None;
        let next_state = self.tick_and_get_next(world, spawner_pos, current_state, &mut spawned);
        if next_state != current_state {
            self.set_state(world, spawner_pos, next_state);
        }
        if next_state != current_state || previous_spawn != self.data.next_mob_spawns_at {
            Self::mark_updated(world, spawner_pos);
        }
        spawned
    }

    #[allow(clippy::too_many_lines)]
    fn tick_and_get_next(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        current_state: TrialSpawnerState,
        spawned: &mut Option<TrialSpawnerSpawn>,
    ) -> TrialSpawnerState {
        let game_time = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_gametime();
        let cooldown_start = self
            .data
            .cooldown_ends_at
            .wrapping_sub(self.target_cooldown_length());
        if matches!(
            current_state,
            TrialSpawnerState::WaitingForPlayers | TrialSpawnerState::Active
        ) {
            if !self.can_spawn_in_level(world) {
                self.data.reset_statistics();
                return TrialSpawnerState::WaitingForPlayers;
            }
            if self
                .next_spawn_data(world, spawner_pos)
                .entity
                .get_string("id")
                .is_none()
                && self.active_config().spawn_potentials.is_empty()
            {
                return TrialSpawnerState::Inactive;
            }
        }

        match current_state {
            TrialSpawnerState::Inactive => {
                if self
                    .next_spawn_data(world, spawner_pos)
                    .entity_type()
                    .is_some()
                {
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Inactive
                }
            }
            TrialSpawnerState::WaitingForPlayers => {
                self.try_detect_players(world, spawner_pos, current_state, game_time);
                if self.data.registered_players.is_empty() {
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Active
                }
            }
            TrialSpawnerState::Active => {
                // Detection can change both the player count and the active configuration.
                let was_ominous = self.is_ominous;
                let (total_mobs_needed, max_simultaneous, ticks_between_spawn) = {
                    let active_config = self.active_config();
                    (
                        active_config
                            .calculate_target_total_mobs(self.data.registered_players.len()),
                        active_config
                            .calculate_target_simultaneous_mobs(self.data.registered_players.len()),
                        active_config.ticks_between_spawn,
                    )
                };

                self.try_detect_players(world, spawner_pos, current_state, game_time);
                if self.is_ominous {
                    self.spawn_ominous_item_spawner(world, spawner_pos, game_time);
                }
                if self.data.total_mobs_spawned >= total_mobs_needed
                    && self.data.current_mobs.is_empty()
                {
                    self.data.cooldown_ends_at = game_time + self.config.target_cooldown_length;
                    self.data.total_mobs_spawned = 0;
                    self.data.next_mob_spawns_at = 0;
                    TrialSpawnerState::WaitingForRewardEjection
                } else {
                    if self.data.total_mobs_spawned < total_mobs_needed
                        && (self.data.current_mobs.len() as i32) < max_simultaneous
                        && game_time >= self.data.next_mob_spawns_at
                        && let Some(new_spawn) = self.spawn_mob(world, spawner_pos)
                    {
                        self.data
                            .current_mobs
                            .insert(new_spawn.entity.get_entity().entity_uuid);
                        self.data.total_mobs_spawned += 1;
                        self.data.next_mob_spawns_at = game_time + i64::from(ticks_between_spawn);
                        let config = if was_ominous {
                            self.ominous_config()
                        } else {
                            self.normal_config()
                        };
                        if let Some(data) = config.pick_spawn_data() {
                            self.data.next_spawn_data = Some(data);
                            Self::mark_updated(world, spawner_pos);
                        }
                        *spawned = Some(new_spawn);
                    }
                    TrialSpawnerState::Active
                }
            }
            TrialSpawnerState::WaitingForRewardEjection => {
                if game_time as f32
                    >= cooldown_start as f32 + Self::DELAY_BEFORE_EJECT_AFTER_KILLING_LAST_MOB
                {
                    world.play_sound(
                        Sound::BlockTrialSpawnerOpenShutter,
                        SoundCategory::Blocks,
                        &spawner_pos.to_centered_f64(),
                    );
                    TrialSpawnerState::EjectingReward
                } else {
                    current_state
                }
            }
            TrialSpawnerState::EjectingReward => {
                if game_time.wrapping_sub(cooldown_start) as f32 % Self::TIME_BETWEEN_EACH_EJECTION
                    != 0.0
                {
                    return current_state;
                }
                let Some(player_id) = self.data.registered_players.iter().copied().next() else {
                    world.play_sound(
                        Sound::BlockTrialSpawnerCloseShutter,
                        SoundCategory::Blocks,
                        &spawner_pos.to_centered_f64(),
                    );
                    self.data.ejecting_loot_table = None;
                    return TrialSpawnerState::Cooldown;
                };
                if self.data.ejecting_loot_table.is_none() {
                    self.data.ejecting_loot_table = self.active_config().pick_loot_table();
                }
                self.eject_reward(world, spawner_pos, self.data.ejecting_loot_table.as_deref());
                self.data.registered_players.remove(&player_id);
                current_state
            }
            TrialSpawnerState::Cooldown => {
                self.try_detect_players(world, spawner_pos, current_state, game_time);
                if !self.data.registered_players.is_empty() {
                    self.data.total_mobs_spawned = 0;
                    self.data.next_mob_spawns_at = 0;
                    return TrialSpawnerState::Active;
                }
                if game_time >= self.data.cooldown_ends_at {
                    self.remove_ominous(world, spawner_pos);
                    self.data.reset();
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Cooldown
                }
            }
        }
    }

    fn override_entity_to_spawn(
        &mut self,
        data: SpawnData,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) {
        self.data.reset();
        let potential = WeightedSpawnData { data, weight: 1 };
        self.config.normal.registry_key = None;
        self.config.normal.spawn_potentials = vec![potential.clone()];
        self.config.ominous.registry_key = None;
        self.config.ominous.spawn_potentials = vec![potential];
        self.set_state(world, spawner_pos, TrialSpawnerState::Inactive);
        Self::mark_updated(world, spawner_pos);
    }

    pub const fn set_player_detector(&mut self, player_detector: PlayerDetector) {
        self.player_detector = player_detector;
    }

    pub const fn override_peaceful_and_mob_spawn_rule(&mut self) {
        self.override_peaceful_and_mob_spawn_rule = true;
    }
}

pub struct TrialSpawnerBlockEntity {
    pub position: BlockPos,
    pub trial_spawner: Mutex<TrialSpawner>,
    world: OnceLock<Weak<World>>,
    changes: BlockEntityChanges,
}

impl BlockEntity for TrialSpawnerBlockEntity {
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
        let block_id = world.get_block_state_id(&self.position);
        if block_id.to_block().id != pumpkin_data::BlockId::TRIAL_SPAWNER {
            return;
        }
        let is_ominous = TrialSpawnerLikeProperties::from_state_id(block_id).ominous;

        let spawned = self
            .trial_spawner
            .lock()
            .ok()
            .and_then(|mut spawner| spawner.tick_server(world, self.position, is_ominous));
        if let Some(spawned) = spawned {
            world.emit_game_event_with_context(
                GameEvent::EntityPlace.name(),
                spawned.position.to_centered_f64(),
                &GameEventContext::new(Some(spawned.entity.as_ref()), None),
            );
        }
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut spawner = TrialSpawner::default();
        spawner.load(nbt);
        Self {
            position,
            world: OnceLock::new(),
            changes: BlockEntityChanges::new(),
            trial_spawner: Mutex::new(spawner),
        }
    }

    fn changes(&self) -> Option<&BlockEntityChanges> {
        Some(&self.changes)
    }

    fn has_unsaved_changes(&self, saved: &NbtCompound) -> bool {
        if self.is_dirty() {
            return true;
        }
        let Ok(spawner) = self.trial_spawner.try_lock() else {
            return true;
        };
        let data = &spawner.data;
        saved.get_long("cooldown_ends_at") != Some(data.cooldown_ends_at)
            || saved.get_long("next_mob_spawns_at") != Some(data.next_mob_spawns_at)
            || saved.get_int("total_mobs_spawned") != Some(data.total_mobs_spawned)
            || saved.get_list("registered_players").map_or(0, <[_]>::len)
                != data.registered_players.len()
            || saved.get_list("current_mobs").map_or(0, <[_]>::len) != data.current_mobs.len()
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Ok(spawner) = self.trial_spawner.lock() {
            spawner.store(nbt);
        }
    }

    fn set_world(&self, world: Weak<World>) {
        if let Some(level) = world.upgrade()
            && let Ok(mut spawner) = self.trial_spawner.lock()
        {
            spawner.config.normal.resolve_datapack(&level);
            spawner.config.ominous.resolve_datapack(&level);
        }
        let _ = self.world.set(world);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        self.trial_spawner.try_lock().ok().map(|spawner| {
            let mut nbt = NbtCompound::new();
            if let Some(world) = self.world.get().and_then(Weak::upgrade)
                && spawner.get_state(&world, self.position) == TrialSpawnerState::Active
            {
                nbt.put_long("next_mob_spawns_at", spawner.data.next_mob_spawns_at);
            }
            if let Some(data) = &spawner.data.next_spawn_data {
                nbt.put_compound("spawn_data", data.to_nbt());
            }
            nbt
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl TrialSpawnerBlockEntity {
    pub const ID: &'static str = "minecraft:trial_spawner";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            world: OnceLock::new(),
            changes: BlockEntityChanges::new(),
            trial_spawner: Mutex::new(TrialSpawner::default()),
        }
    }

    #[must_use]
    pub fn with_config(position: BlockPos, config: TrialSpawnerFullConfig) -> Self {
        Self {
            position,
            world: OnceLock::new(),
            changes: BlockEntityChanges::new(),
            trial_spawner: Mutex::new(TrialSpawner::new(config, PlayerDetector::default())),
        }
    }

    #[must_use]
    pub fn from_key(position: BlockPos, key: &TrialSpawnerKey) -> Self {
        Self::with_config(position, TrialSpawnerFullConfig::from_key(key))
    }

    pub fn set_entity_type(
        &self,
        entity_type: &'static EntityType,
        data: Option<&NbtCompound>,
        world: &Arc<World>,
    ) {
        let spawn_data = data.map_or_else(
            || SpawnData::from_entity_type(entity_type),
            |tag| {
                let mut spawn_data = SpawnData::default();
                spawn_data.set_entity(entity_type, Some(tag));
                spawn_data
            },
        );
        if let Ok(mut spawner) = self.trial_spawner.lock() {
            spawner.override_entity_to_spawn(spawn_data, world, self.position);
        }
    }

    pub fn set_trial_spawner_key(&self, key: &TrialSpawnerKey, world: &Arc<World>) {
        if let Ok(mut spawner) = self.trial_spawner.lock() {
            spawner.config = TrialSpawnerFullConfig::from_key(key);
            spawner.config.normal.resolve_datapack(world);
            spawner.config.ominous.resolve_datapack(world);
            spawner.data.reset();
            spawner.set_state(world, self.position, TrialSpawnerState::Inactive);
            TrialSpawner::mark_updated(world, self.position);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::entity::{
        Entity,
        ai::test_support,
        mob::{Mob, MobEntity},
    };
    use crate::world::game_event::GameEventListener;
    use pumpkin_data::{Block, dimension::Dimension};
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;

    struct SpawnEvents {
        listener: MobEntity,
        spawner: Arc<TrialSpawnerBlockEntity>,
        placements: Mutex<Vec<(Vector3<f64>, Option<Uuid>)>>,
    }

    impl Mob for SpawnEvents {
        fn get_mob_entity(&self) -> &MobEntity {
            &self.listener
        }

        fn for_each_game_event_listener(&self, visit: &mut dyn FnMut(&dyn GameEventListener)) {
            visit(self);
        }
    }

    impl GameEventListener for SpawnEvents {
        fn listener_position(&self) -> Vector3<f64> {
            self.get_entity().pos.load()
        }

        fn listener_radius(&self) -> i32 {
            GameEvent::EntityPlace.notification_radius()
        }

        fn handle_game_event(
            &self,
            _world: &World,
            event: GameEvent,
            context: &GameEventContext<'_>,
            position: Vector3<f64>,
        ) -> bool {
            if event != GameEvent::EntityPlace {
                return false;
            }
            let source = context
                .source_entity
                .map(|entity| entity.get_entity().entity_uuid);
            // World::post_game_event calls listeners inline during the block entity tick.
            let recorded_spawn = self
                .spawner
                .trial_spawner
                .try_lock()
                .ok()
                .and_then(|spawner| spawner.data.current_mobs.iter().next().copied());
            assert_eq!(source, recorded_spawn);
            self.placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((position, source));
            true
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flooded_trial_spawner_counts_only_the_spawn_after_draining()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let below = BlockPos::new(8, 63, 8);
        let above = BlockPos::new(8, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(&below, Block::STONE.default_state.id, BlockFlags::empty());
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(&above, Block::WATER.default_state.id, BlockFlags::empty());

        let mut config = TrialSpawnerFullConfig::from_key(&TrialSpawnerKey::Breeze);
        config.normal.spawn_range = 0;
        let mut trial = TrialSpawner::new(config, PlayerDetector::default());
        trial.data.registered_players.insert(Uuid::new_v4());
        trial.set_state(&world, pos, TrialSpawnerState::Active);
        let spawner = Arc::new(TrialSpawnerBlockEntity {
            position: pos,
            world: OnceLock::new(),
            changes: BlockEntityChanges::new(),
            trial_spawner: Mutex::new(trial),
        });
        world.add_block_entity(spawner.clone());
        let events = Arc::new(SpawnEvents {
            listener: MobEntity::new(Entity::new(
                world.clone(),
                Vector3::new(12.5, 65.0, 8.5),
                &EntityType::ZOMBIE,
            )),
            spawner: spawner.clone(),
            placements: Mutex::new(Vec::new()),
        });
        assert!(world.add_entity_silent(events.clone()));

        let spawn_count = || {
            spawner
                .trial_spawner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .data
                .total_mobs_spawned
        };
        for _ in 0..64 {
            spawner.tick(&world);
        }
        assert_eq!(spawn_count(), 0);
        assert!(
            events
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );

        world.set_block_state(&above, Block::AIR.default_state.id, BlockFlags::empty());
        for _ in 0..64 {
            spawner.tick(&world);
            if spawn_count() > 0 {
                break;
            }
        }
        assert_eq!(spawn_count(), 1);
        // The chunk sender reads this snapshot, so the flush has to see the spawn.
        world.flush_block_entities();
        let saved_spawns = world
            .level
            .read_chunk_sync(&pos.chunk_position(), |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&pos)
                    .and_then(|nbt| nbt.get_int("total_mobs_spawned"))
            })
            .flatten();
        assert_eq!(saved_spawns, Some(1));
        let placements = std::mem::take(
            &mut *events
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let [(position, Some(uuid))] = placements.as_slice() else {
            return Err(
                "Expected one entity placement event after releasing the spawner lock".into(),
            );
        };
        let breeze = world
            .get_entity_by_uuid(*uuid)
            .ok_or("Missing spawned Breeze")?;
        assert_eq!(breeze.get_entity().entity_type, &EntityType::BREEZE);
        assert_eq!(*position, above.to_centered_f64());

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn trial_spawner_resumes_ejection_from_cooldown_start()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );

        let mut saved = NbtCompound::new();
        saved.put_long("cooldown_ends_at", 36_100);
        saved.put_list(
            "registered_players",
            vec![NbtTag::uuid(Uuid::new_v4()), NbtTag::uuid(Uuid::new_v4())],
        );
        saved.put_string(
            "ejecting_loot_table",
            "minecraft:spawners/trial_chamber/key".to_owned(),
        );
        let mut trial = TrialSpawner::default();
        trial.load(&saved);
        trial.set_state(&world, pos, TrialSpawnerState::WaitingForRewardEjection);
        for (time, state, players) in [
            (139, TrialSpawnerState::WaitingForRewardEjection, 2),
            (140, TrialSpawnerState::EjectingReward, 2),
            (160, TrialSpawnerState::EjectingReward, 1),
            (180, TrialSpawnerState::EjectingReward, 1),
            (190, TrialSpawnerState::EjectingReward, 0),
            (220, TrialSpawnerState::Cooldown, 0),
        ] {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time;
            trial.tick_server(&world, pos, false);
            assert_eq!(trial.get_state(&world, pos), state, "tick {time}");
            assert_eq!(trial.data.registered_players.len(), players, "tick {time}");
        }
        assert!(trial.data.ejecting_loot_table.is_none());
        assert_eq!(
            world
                .entities
                .load()
                .iter()
                .filter(|e| e.get_entity().entity_type == &EntityType::ITEM)
                .count(),
            2
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn trial_spawner_activation_and_omen() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "TrialOne")?;
        let (other, _other_peer) = test_support::java_sound_recipient(&server, &world, "TrialTwo")?;
        player.get_entity().set_pos(Vector3::new(10.5, 64.0, 8.5));
        other.get_entity().set_pos(Vector3::new(12.5, 64.0, 8.5));
        let start = (-pos.as_long()).rem_euclid(20);
        let age = |time| {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time;
        };
        age(start);
        let be = TrialSpawnerBlockEntity::from_key(pos, &TrialSpawnerKey::MeleeZombie);
        be.set_world(Arc::downgrade(&world));
        be.tick(&world);
        let waiting = be.chunk_data_nbt().ok_or("no update")?;
        assert_eq!(waiting.child_tags.len(), 1);
        assert!(waiting.get_compound("spawn_data").is_some());
        be.tick(&world);
        let update = be.chunk_data_nbt().ok_or("no active update")?;
        assert_eq!(update.get_long("next_mob_spawns_at"), Some(start + 40));
        assert_eq!(update.child_tags.len(), 2);
        let mut saved = NbtCompound::new();
        be.write_nbt(&mut saved);
        assert_eq!(
            saved.get_list("registered_players").map(<[_]>::len),
            Some(2)
        );
        assert_eq!(
            saved.get_string("normal_config"),
            Some("minecraft:trial_chamber/melee/zombie/normal")
        );
        player.add_effect(Effect {
            effect_type: &StatusEffect::BAD_OMEN,
            duration: 1000,
            amplifier: 2,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: true,
        });
        age(start + 20);
        be.tick(&world);
        assert!(!player.has_effect(&StatusEffect::BAD_OMEN));
        assert_eq!(
            player
                .get_effect(&StatusEffect::TRIAL_OMEN)
                .map(|e| e.duration),
            Some(54_000)
        );
        let mut saved = NbtCompound::new();
        be.write_nbt(&mut saved);
        assert_eq!(saved.get_long("cooldown_ends_at"), Some(start + 180));
        assert!(saved.get_compound("spawn_data").is_none());
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn trial_spawner_config_scaling() {
        let config = TrialSpawnerConfig {
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ..Default::default()
        };

        // 1 player
        assert_eq!(config.calculate_target_total_mobs(1), 6);
        assert_eq!(config.calculate_target_simultaneous_mobs(1), 2);

        // 2 players
        assert_eq!(config.calculate_target_total_mobs(2), 8);
        assert_eq!(config.calculate_target_simultaneous_mobs(2), 3);

        // 3 players
        assert_eq!(config.calculate_target_total_mobs(3), 10);
        assert_eq!(config.calculate_target_simultaneous_mobs(3), 4);
    }

    #[test]
    fn trial_spawner_nbt_roundtrip() {
        let mut original = TrialSpawner::default();
        let test_uuid = Uuid::new_v4();
        original.data.registered_players.insert(test_uuid);
        original.data.total_mobs_spawned = 3;
        original.data.cooldown_ends_at = 12345;
        original.config.target_cooldown_length = 36000;
        original.config.required_player_range = 14;

        let mut nbt = NbtCompound::new();
        original.store(&mut nbt);

        let mut loaded = TrialSpawner::default();
        loaded.load(&nbt);

        assert_eq!(loaded.data.total_mobs_spawned, 3);
        assert_eq!(loaded.data.cooldown_ends_at, 12345);
        assert_eq!(loaded.config.target_cooldown_length, 36000);
        assert_eq!(loaded.config.required_player_range, 14);
        assert!(loaded.data.registered_players.contains(&test_uuid));
    }
}
