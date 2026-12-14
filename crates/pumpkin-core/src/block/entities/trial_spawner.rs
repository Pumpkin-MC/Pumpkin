use rustc_hash::FxHashSet;
use std::sync::{Arc, Mutex};

use pumpkin_data::block_properties::{TrialSpawnerLikeProperties, TrialSpawnerState};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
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
use rand::RngExt;
use uuid::Uuid;

use super::BlockEntity;
use crate::entity::EntityBase;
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
                        if !ent.is_alive() {
                            return None;
                        }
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

/// Spawn data configuration for an entity to spawn.
#[derive(Clone, Debug)]
pub struct SpawnData {
    pub entity_type: Option<&'static EntityType>,
    pub custom_spawn_rules: Option<NbtCompound>,
    pub equipment: Option<NbtCompound>,
    pub raw_entity_nbt: Option<NbtCompound>,
}

impl Default for SpawnData {
    fn default() -> Self {
        Self {
            entity_type: Some(&EntityType::ZOMBIE),
            custom_spawn_rules: None,
            equipment: None,
            raw_entity_nbt: None,
        }
    }
}

impl SpawnData {
    #[must_use]
    pub const fn from_entity_type(entity_type: &'static EntityType) -> Self {
        Self {
            entity_type: Some(entity_type),
            custom_spawn_rules: None,
            equipment: None,
            raw_entity_nbt: None,
        }
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let entity_compound = nbt.get_compound("entity").cloned();
        let entity_type = entity_compound
            .as_ref()
            .and_then(|e| e.get_string("id"))
            .or_else(|| nbt.get_string("id"))
            .and_then(|id| EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id)));

        Self {
            entity_type,
            custom_spawn_rules: nbt.get_compound("custom_spawn_rules").cloned(),
            equipment: nbt.get_compound("equipment").cloned(),
            raw_entity_nbt: entity_compound,
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(entity_type) = self.entity_type {
            let mut entity_compound = self.raw_entity_nbt.clone().unwrap_or_default();
            entity_compound.put_string("id", format!("minecraft:{}", entity_type.resource_name));
            nbt.put_compound("entity", entity_compound);
        }
        if let Some(rules) = &self.custom_spawn_rules {
            nbt.put_compound("custom_spawn_rules", rules.clone());
        }
        if let Some(equipment) = &self.equipment {
            nbt.put_compound("equipment", equipment.clone());
        }
    }
}

#[derive(Clone, Debug)]
pub struct WeightedSpawnData {
    pub data: SpawnData,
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
            spawn_range: 4,
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ticks_between_spawn: 40,
            spawn_potentials: vec![WeightedSpawnData {
                data: SpawnData::default(),
                weight: 1,
            }],
            loot_tables_to_eject: Vec::new(),
            items_to_drop_when_ominous: None,
        }
    }
}

impl From<&pumpkin_data::trial_spawner::TrialSpawnerConfigData> for TrialSpawnerConfig {
    fn from(data: &pumpkin_data::trial_spawner::TrialSpawnerConfigData) -> Self {
        let spawn_potentials = data
            .spawn_potentials
            .iter()
            .map(|sp| {
                let entity_type = EntityType::from_name(
                    sp.entity_id
                        .strip_prefix("minecraft:")
                        .unwrap_or(sp.entity_id),
                );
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
                WeightedSpawnData {
                    data: SpawnData {
                        entity_type,
                        custom_spawn_rules: None,
                        equipment,
                        raw_entity_nbt: Some(entity),
                    },
                    weight: sp.weight,
                }
            })
            .collect();

        let loot_tables_to_eject = data
            .loot_tables_to_eject
            .iter()
            .map(|lt| WeightedLootTable {
                data: lt.loot_table.to_string(),
                weight: lt.weight,
            })
            .collect();

        Self {
            spawn_range: data.spawn_range,
            total_mobs: data.total_mobs,
            simultaneous_mobs: data.simultaneous_mobs,
            total_mobs_added_per_player: data.total_mobs_added_per_player,
            simultaneous_mobs_added_per_player: data.simultaneous_mobs_added_per_player,
            ticks_between_spawn: data.ticks_between_spawn,
            spawn_potentials,
            loot_tables_to_eject,
            items_to_drop_when_ominous: data.items_to_drop_when_ominous.map(ToString::to_string),
        }
    }
}

impl TrialSpawnerConfig {
    pub const DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS: &'static str =
        "minecraft:spawners/trial_chamber/items_to_drop_when_ominous";
    pub const TICKS_BETWEEN_ITEM_SPAWNERS: i64 = 160;

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        if let Some(cfg) = pumpkin_data::trial_spawner::get_trial_spawner_config(key) {
            return Some(Self::from(cfg));
        }
        if let Some(trial_key) = TrialSpawnerKey::from_name(key) {
            return Some(Self::from(trial_key.normal_config()));
        }
        let with_normal = format!("{key}/normal");
        if let Some(cfg) = pumpkin_data::trial_spawner::get_trial_spawner_config(&with_normal) {
            return Some(Self::from(cfg));
        }
        None
    }

    #[must_use]
    pub fn from_ominous_key(key: &str) -> Option<Self> {
        if let Some(cfg) = pumpkin_data::trial_spawner::get_trial_spawner_config(key) {
            return Some(Self::from(cfg));
        }
        if let Some(trial_key) = TrialSpawnerKey::from_name(key) {
            return Some(Self::from(trial_key.ominous_config()));
        }
        let with_ominous = format!("{key}/ominous");
        if let Some(cfg) = pumpkin_data::trial_spawner::get_trial_spawner_config(&with_ominous) {
            return Some(Self::from(cfg));
        }
        None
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
    pub fn with_spawning(&self, entity_type: &'static EntityType) -> Self {
        let mut clone = self.clone();
        clone.spawn_potentials = vec![WeightedSpawnData {
            data: SpawnData::from_entity_type(entity_type),
            weight: 1,
        }];
        clone
    }

    #[must_use]
    pub fn pick_spawn_data(&self) -> Option<SpawnData> {
        if self.spawn_potentials.is_empty() {
            return Some(SpawnData::default());
        }
        let total_weight: i32 = self.spawn_potentials.iter().map(|p| p.weight.max(1)).sum();
        if total_weight <= 0 {
            return self.spawn_potentials.first().map(|p| p.data.clone());
        }
        let mut roll = rand::rng().random_range(0..total_weight);
        for potential in &self.spawn_potentials {
            let weight = potential.weight.max(1);
            if roll < weight {
                return Some(potential.data.clone());
            }
            roll -= weight;
        }
        self.spawn_potentials.first().map(|p| p.data.clone())
    }

    #[must_use]
    pub fn pick_loot_table(&self) -> Option<String> {
        if self.loot_tables_to_eject.is_empty() {
            return None;
        }
        let total_weight: i32 = self
            .loot_tables_to_eject
            .iter()
            .map(|p| p.weight.max(1))
            .sum();
        if total_weight <= 0 {
            return self.loot_tables_to_eject.first().map(|p| p.data.clone());
        }
        let mut roll = rand::rng().random_range(0..total_weight);
        for loot in &self.loot_tables_to_eject {
            let weight = loot.weight.max(1);
            if roll < weight {
                return Some(loot.data.clone());
            }
            roll -= weight;
        }
        self.loot_tables_to_eject.first().map(|p| p.data.clone())
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut cfg = Self::default();

        if let Some(v) = nbt.get_int("spawn_range") {
            cfg.spawn_range = v;
        }
        if let Some(v) = nbt
            .get_float("total_mobs")
            .or_else(|| nbt.get_double("total_mobs").map(|d| d as f32))
            .or_else(|| nbt.get_int("total_mobs").map(|i| i as f32))
        {
            cfg.total_mobs = v;
        }
        if let Some(v) = nbt
            .get_float("simultaneous_mobs")
            .or_else(|| nbt.get_double("simultaneous_mobs").map(|d| d as f32))
            .or_else(|| nbt.get_int("simultaneous_mobs").map(|i| i as f32))
        {
            cfg.simultaneous_mobs = v;
        }
        if let Some(v) = nbt
            .get_float("total_mobs_added_per_player")
            .or_else(|| {
                nbt.get_double("total_mobs_added_per_player")
                    .map(|d| d as f32)
            })
            .or_else(|| nbt.get_int("total_mobs_added_per_player").map(|i| i as f32))
        {
            cfg.total_mobs_added_per_player = v;
        }
        if let Some(v) = nbt
            .get_float("simultaneous_mobs_added_per_player")
            .or_else(|| {
                nbt.get_double("simultaneous_mobs_added_per_player")
                    .map(|d| d as f32)
            })
            .or_else(|| {
                nbt.get_int("simultaneous_mobs_added_per_player")
                    .map(|i| i as f32)
            })
        {
            cfg.simultaneous_mobs_added_per_player = v;
        }
        if let Some(v) = nbt.get_int("ticks_between_spawn") {
            cfg.ticks_between_spawn = v;
        }

        if let Some(list) = nbt.get_list("spawn_potentials") {
            let potentials: Vec<WeightedSpawnData> = list
                .iter()
                .filter_map(|tag| {
                    let compound = tag.extract_compound()?;
                    let data_compound = compound.get_compound("data")?;
                    let weight = compound.get_int("weight").unwrap_or(1);
                    Some(WeightedSpawnData {
                        data: SpawnData::from_nbt(data_compound),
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
                    let weight = compound.get_int("weight").unwrap_or(1);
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
            let mut data_cmp = NbtCompound::new();
            pot.data.write_nbt(&mut data_cmp);
            pot_cmp.put_compound("data", data_cmp);
            potentials_list.push(NbtTag::Compound(pot_cmp));
        }
        nbt.put("spawn_potentials", NbtTag::List(potentials_list));

        if !self.loot_tables_to_eject.is_empty() {
            let mut loot_list = Vec::new();
            for loot in &self.loot_tables_to_eject {
                let mut loot_cmp = NbtCompound::new();
                loot_cmp.put_string("data", loot.data.clone());
                loot_cmp.put_int("weight", loot.weight);
                loot_list.push(NbtTag::Compound(loot_cmp));
            }
            nbt.put("loot_tables_to_eject", NbtTag::List(loot_list));
        }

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
            target_cooldown_length: 36000,
            required_player_range: 14,
        }
    }
}

impl TrialSpawnerFullConfig {
    #[must_use]
    pub fn from_key(key: &pumpkin_data::trial_spawner::TrialSpawnerKey) -> Self {
        Self {
            normal: TrialSpawnerConfig::from(key.normal_config()),
            ominous: TrialSpawnerConfig::from(key.ominous_config()),
            target_cooldown_length: 36000,
            required_player_range: 14,
        }
    }

    #[must_use]
    pub fn override_entity(&self, entity_type: &'static EntityType) -> Self {
        Self {
            normal: self.normal.with_spawning(entity_type),
            ominous: self.ominous.with_spawning(entity_type),
            target_cooldown_length: self.target_cooldown_length,
            required_player_range: self.required_player_range,
        }
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        if let Some(key_str) = nbt.get_string("key").or_else(|| nbt.get_string("config"))
            && let Some(trial_key) = TrialSpawnerKey::from_name(key_str)
        {
            return Self::from_key(&trial_key);
        }

        let normal = nbt
            .get_compound("normal_config")
            .map(TrialSpawnerConfig::from_nbt)
            .or_else(|| {
                nbt.get_string("normal_config")
                    .and_then(TrialSpawnerConfig::from_key)
            })
            .unwrap_or_default();
        let ominous = nbt
            .get_compound("ominous_config")
            .map(TrialSpawnerConfig::from_nbt)
            .or_else(|| {
                nbt.get_string("ominous_config")
                    .and_then(TrialSpawnerConfig::from_ominous_key)
            })
            .unwrap_or_default();

        let target_cooldown_length = nbt
            .get_long("target_cooldown_length")
            .or_else(|| nbt.get_int("target_cooldown_length").map(i64::from))
            .unwrap_or(36000);

        let required_player_range = nbt.get_int("required_player_range").unwrap_or(14);

        Self {
            normal,
            ominous,
            target_cooldown_length,
            required_player_range,
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let mut normal_cmp = NbtCompound::new();
        self.normal.write_nbt(&mut normal_cmp);
        nbt.put_compound("normal_config", normal_cmp);

        let mut ominous_cmp = NbtCompound::new();
        self.ominous.write_nbt(&mut ominous_cmp);
        nbt.put_compound("ominous_config", ominous_cmp);

        nbt.put_long("target_cooldown_length", self.target_cooldown_length);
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
    pub next_spawn_data: Option<SpawnData>,
    pub ejecting_loot_table: Option<String>,
    dispensing: DispensingCache,
}

impl TrialSpawnerStateData {
    pub fn reset(&mut self) {
        self.registered_players.clear();
        self.current_mobs.clear();
        self.total_mobs_spawned = 0;
        self.next_mob_spawns_at = 0;
        self.cooldown_ends_at = 0;
        self.next_spawn_data = None;
        self.ejecting_loot_table = None;
        self.dispensing.0 = None;
    }

    pub fn reset_after_becoming_ominous(&mut self, game_time: i64) {
        self.current_mobs.clear();
        self.next_mob_spawns_at = game_time + TrialSpawner::DETECT_PLAYER_SPAWN_BUFFER;
        self.cooldown_ends_at = game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
        self.total_mobs_spawned = 0;
        self.next_spawn_data = None;
        self.dispensing.0 = None;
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
            self.dispensing.0 = Some(entries);
        }
        self.dispensing.0.as_deref().unwrap_or(&[])
    }

    #[must_use]
    pub fn has_mob_to_spawn(&self, config: &TrialSpawnerConfig) -> bool {
        if self
            .next_spawn_data
            .as_ref()
            .and_then(|d| d.entity_type)
            .is_some()
        {
            return true;
        }
        !config.spawn_potentials.is_empty()
    }

    pub fn get_or_create_next_spawn_data(
        &mut self,
        config: &TrialSpawnerConfig,
    ) -> Option<&SpawnData> {
        if self.next_spawn_data.is_none() {
            self.next_spawn_data = config.pick_spawn_data();
        }
        self.next_spawn_data.as_ref()
    }

    pub fn try_detect_players(
        &mut self,
        world: &World,
        spawner_pos: BlockPos,
        range: i32,
        detector: &PlayerDetector,
    ) -> bool {
        let detected = detector.detect(world, spawner_pos, range);
        let mut newly_detected = false;
        for uuid in detected {
            if self.registered_players.insert(uuid) {
                newly_detected = true;
            }
        }
        newly_detected
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut data = Self::default();

        let read_uuid_list = |name: &str| -> FxHashSet<Uuid> {
            let mut set = FxHashSet::default();
            if let Some(list) = nbt.get_list(name) {
                for tag in list {
                    match tag {
                        NbtTag::IntArray(arr) if arr.len() == 4 => {
                            let value = ((arr[0] as u128) << 96)
                                | (((arr[1] as u32) as u128) << 64)
                                | (((arr[2] as u32) as u128) << 32)
                                | ((arr[3] as u32) as u128);
                            set.insert(Uuid::from_u128(value));
                        }
                        NbtTag::String(s) => {
                            if let Ok(uuid) = Uuid::parse_str(s) {
                                set.insert(uuid);
                            }
                        }
                        _ => {}
                    }
                }
            }
            set
        };

        data.registered_players = read_uuid_list("registered_players");
        data.current_mobs = read_uuid_list("current_mobs");

        if let Some(v) = nbt
            .get_long("cooldown_ends_at")
            .or_else(|| nbt.get_int("cooldown_ends_at").map(i64::from))
        {
            data.cooldown_ends_at = v;
        }

        if let Some(v) = nbt
            .get_long("next_mob_spawns_at")
            .or_else(|| nbt.get_int("next_mob_spawns_at").map(i64::from))
        {
            data.next_mob_spawns_at = v;
        }

        if let Some(v) = nbt.get_int("total_mobs_spawned") {
            data.total_mobs_spawned = v;
        }

        if let Some(spawn_data_cmp) = nbt.get_compound("spawn_data") {
            data.next_spawn_data = Some(SpawnData::from_nbt(spawn_data_cmp));
        }

        if let Some(loot) = nbt.get_string("ejecting_loot_table") {
            data.ejecting_loot_table = Some(loot.to_string());
        }

        data
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let write_uuid_list = |set: &FxHashSet<Uuid>| -> Vec<NbtTag> {
            set.iter()
                .map(|u| {
                    let value = u.as_u128();
                    NbtTag::IntArray(vec![
                        (value >> 96) as i32,
                        ((value >> 64) & 0xFFFF_FFFF) as i32,
                        ((value >> 32) & 0xFFFF_FFFF) as i32,
                        (value & 0xFFFF_FFFF) as i32,
                    ])
                })
                .collect()
        };

        nbt.put(
            "registered_players",
            NbtTag::List(write_uuid_list(&self.registered_players)),
        );
        nbt.put(
            "current_mobs",
            NbtTag::List(write_uuid_list(&self.current_mobs)),
        );
        nbt.put_long("cooldown_ends_at", self.cooldown_ends_at);
        nbt.put_long("next_mob_spawns_at", self.next_mob_spawns_at);
        nbt.put_int("total_mobs_spawned", self.total_mobs_spawned);

        if let Some(spawn_data) = &self.next_spawn_data {
            let mut spawn_cmp = NbtCompound::new();
            spawn_data.write_nbt(&mut spawn_cmp);
            nbt.put_compound("spawn_data", spawn_cmp);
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
    pub const DETECT_PLAYER_SPAWN_BUFFER: i64 = 40;
    pub const DEFAULT_TARGET_COOLDOWN_LENGTH: i64 = 36000;
    pub const DEFAULT_PLAYER_SCAN_RANGE: i32 = 14;
    pub const MAX_MOB_TRACKING_DISTANCE: f64 = 47.0;
    pub const MAX_MOB_TRACKING_DISTANCE_SQR: f64 = 47.0 * 47.0;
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
                let ent = entity.get_entity();
                let block_pos =
                    BlockPos::floored(ent.pos.load().x, ent.pos.load().y, ent.pos.load().z);
                world.sync_world_event(
                    WorldEvent::ParticlesTrialSpawnerSpawnMobAt,
                    block_pos,
                    TrialSpawnerFlameParticle::Normal.encode(),
                );
                world.remove_entity(entity.as_ref());
            }
        }

        self.data.reset_after_becoming_ominous(game_time);
        self.data.next_mob_spawns_at =
            game_time + i64::from(self.active_config().ticks_between_spawn);
    }

    fn try_detect_players(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        state: TrialSpawnerState,
        game_time: i64,
    ) {
        if spawner_pos.as_long().wrapping_add(game_time) % 20 != 0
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
                    let duration = 18000 * amplifier;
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
        let block = world.get_block(&spawner_pos);
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            TrialSpawnerLikeProperties::from_state_id(block_id).trial_spawner_state
        } else {
            TrialSpawnerState::Inactive
        }
    }

    pub fn set_state(&self, world: &Arc<World>, spawner_pos: BlockPos, state: TrialSpawnerState) {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = world.get_block(&spawner_pos);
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
        let block = world.get_block(&spawner_pos);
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

    #[allow(clippy::too_many_lines)]
    pub(crate) fn spawn_mob(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) -> Option<TrialSpawnerSpawn> {
        let (entity_type, spawn_range, equipment_loot_table, entity_nbt) = {
            let active_cfg = if self.is_ominous {
                &self.config.ominous
            } else {
                &self.config.normal
            };
            let spawn_data = self.data.get_or_create_next_spawn_data(active_cfg);
            let ent_type = spawn_data.and_then(|sd| sd.entity_type)?;
            let equip = spawn_data
                .and_then(|sd| {
                    sd.equipment
                        .as_ref()
                        .and_then(|eq| eq.get_string("loot_table"))
                })
                .map(ToString::to_string);
            let entity_nbt = spawn_data
                .and_then(|sd| sd.raw_entity_nbt.clone())
                .unwrap_or_default();
            (ent_type, active_cfg.spawn_range, equip, entity_nbt)
        };

        let mut rng = rand::rng();
        let spawn_pos = entity_nbt
            .get_list("Pos")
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
            });

        let spawn_block_pos = BlockPos::floored_v(spawn_pos);
        if !World::is_valid(spawn_block_pos) {
            return None;
        }
        let spawn_box = entity_type.get_spawn_bounding_box(spawn_pos.x, spawn_pos.y, spawn_pos.z);
        if !world.is_space_empty(spawn_box)
            || !Self::in_line_of_sight(world, spawner_pos.to_centered_f64(), spawn_pos)
            || !crate::entity::r#type::check_spawn_rules(
                entity_type,
                world.as_ref(),
                &spawn_block_pos,
                world.is_thundering(),
                crate::entity::mob::spawn::EntitySpawnReason::TrialSpawner,
            )
        {
            return None;
        }

        let entity = crate::entity::r#type::load_entity(entity_type, spawn_pos, &entity_nbt, world);
        let entities = crate::entity::r#type::self_and_passengers(&entity);
        for loaded in &entities {
            let base = loaded.get_entity();
            base.set_pos(spawn_pos);
            base.set_rotation(rng.random::<f32>() * 360.0, 0.0);
        }

        if !world.no_entity_collision(Some(entity.as_ref()), spawn_box)
            || entity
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
            return None;
        }

        // finalizes only when the entity compound is just the id.
        if entity_nbt.child_tags.len() <= 1 {
            crate::entity::mob::spawn::finalize_spawn(
                &entity,
                world,
                crate::entity::mob::spawn::EntitySpawnReason::TrialSpawner,
                None,
            );
        }
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().set_persistence_required();
        }

        if let Some(equip) = equipment_loot_table
            && let Some(loot_table) = world.get_loot_table(&equip)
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
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut equipment_changes = Vec::new();
            for item in items {
                let slot = item
                    .get_data_component::<pumpkin_data::data_component_impl::EquippableImpl>()
                    .map_or(EquipmentSlot::MAIN_HAND, |eq| eq.slot.clone());
                equipment.put(&slot, item.clone());
                equipment_changes.push((slot, item));
            }
            drop(equipment);
            living.send_equipment_changes(&equipment_changes);
        }

        if entities.iter().any(|entity| {
            world
                .get_entity_by_uuid(entity.get_entity().entity_uuid)
                .is_some()
        }) || !world.spawn_entity(entity.clone())
        {
            return None;
        }
        // Parents come first. A cancelled spawn must not leave a saved rider or spawn its children.
        for passenger in entities.into_iter().skip(1) {
            let Some(vehicle) = passenger.get_entity().get_vehicle() else {
                continue;
            };
            let parent = vehicle.get_entity();
            if world.get_entity_by_id(parent.entity_id).is_some() {
                let id = passenger.get_entity().entity_id;
                if !world.spawn_entity(passenger) {
                    parent.remove_passenger_sync(id);
                }
            }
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

    fn in_line_of_sight(world: &World, origin: Vector3<f64>, dest: Vector3<f64>) -> bool {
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
        let config = self.active_config().clone();
        let dispensing = self.data.get_dispensing_items(world, &config, spawner_pos);
        let total_weight: i32 = dispensing.iter().map(|(_, w)| *w).sum();
        if total_weight <= 0 {
            return;
        }

        let mut rng = rand::rng();
        let mut roll = rng.random_range(0..total_weight);
        let mut chosen = None;
        for (stack, weight) in dispensing {
            if roll < *weight {
                chosen = Some(stack.clone());
                break;
            }
            roll -= *weight;
        }
        let Some(item_to_dispense) = chosen.filter(|s| !s.is_empty()) else {
            return;
        };

        if game_time < self.data.cooldown_ends_at {
            return;
        }

        let Some(pos) = self.calculate_position_to_spawn_spawner(world, spawner_pos) else {
            return;
        };

        let item_spawner = crate::entity::ominous_item_spawner::OminousItemSpawnerEntity::create(
            world.clone(),
            pos,
            item_to_dispense,
        );
        world.spawn_entity(item_spawner);

        let pitch = (rng.random::<f32>() - rng.random::<f32>()).mul_add(0.2, 1.0);
        let sound_pos = BlockPos::floored_v(pos).to_centered_f64();
        world.play_sound_fine(
            Sound::BlockTrialSpawnerSpawnItemBegin,
            SoundCategory::Blocks,
            &sound_pos,
            1.0,
            pitch,
        );
        self.data.cooldown_ends_at = game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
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
                (ent.is_alive() && pos.squared_distance_to_vec(&center) <= max_dist_sq)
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
                (ent.is_alive() && pos.squared_distance_to_vec(&center) <= max_dist_sq)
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
            entity_pos.y + f64::from(entity_height) + 2.0 + f64::from(rng.random_range(0..4)),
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
            .get_block_state(&block_pos_down)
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
                world.drop_stack(&spawner_pos, stack);
                dropped_any = true;
            }
        }

        if !dropped_any {
            let key_item = if self.is_ominous {
                &Item::OMINOUS_TRIAL_KEY
            } else {
                &Item::TRIAL_KEY
            };
            world.drop_stack(&spawner_pos, ItemStack::new(1, key_item));
        }

        world.sync_world_event(WorldEvent::AnimationTrialSpawnerEjectItem, spawner_pos, 0);
    }

    fn tick_server(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        is_ominous: bool,
    ) -> Option<TrialSpawnerSpawn> {
        self.is_ominous = is_ominous;
        let current_state = self.get_state(world, spawner_pos);

        let max_dist_sq = Self::MAX_MOB_TRACKING_DISTANCE_SQR;
        let center = spawner_pos.to_centered_f64();
        let mut removed = false;
        self.data.current_mobs.retain(|id| {
            if let Some(entity) = world.get_entity_by_uuid(*id) {
                let ent = entity.get_entity();
                if ent.is_alive() && ent.pos.load().squared_distance_to_vec(&center) <= max_dist_sq
                {
                    return true;
                }
            }
            removed = true;
            false
        });

        if removed {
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
        let can_spawn = self.can_spawn_in_level(world);
        let has_mob = self.data.has_mob_to_spawn(self.active_config());

        match current_state {
            TrialSpawnerState::Inactive => {
                if can_spawn && has_mob {
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Inactive
                }
            }
            TrialSpawnerState::WaitingForPlayers => {
                if !can_spawn || !has_mob {
                    return TrialSpawnerState::Inactive;
                }

                self.try_detect_players(world, spawner_pos, current_state, game_time);

                if self.data.registered_players.is_empty() {
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Active
                }
            }
            TrialSpawnerState::Active => {
                if !can_spawn || !has_mob {
                    return TrialSpawnerState::Inactive;
                }

                self.try_detect_players(world, spawner_pos, current_state, game_time);
                if self.is_ominous {
                    self.spawn_ominous_item_spawner(world, spawner_pos, game_time);
                }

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

                if self.data.total_mobs_spawned >= total_mobs_needed
                    && self.data.current_mobs.is_empty()
                {
                    self.data.cooldown_ends_at = game_time + self.config.target_cooldown_length;
                    self.data.total_mobs_spawned = 0;
                    self.data.ejecting_loot_table = self.active_config().pick_loot_table();
                    self.data.next_mob_spawns_at = game_time + 40;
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
                        *spawned = Some(new_spawn);
                    }
                    TrialSpawnerState::Active
                }
            }
            TrialSpawnerState::WaitingForRewardEjection => {
                if game_time >= self.data.next_mob_spawns_at {
                    world.play_sound(
                        Sound::BlockTrialSpawnerOpenShutter,
                        SoundCategory::Blocks,
                        &spawner_pos.to_f64(),
                    );
                    self.data.next_mob_spawns_at = game_time + 20;
                    TrialSpawnerState::EjectingReward
                } else {
                    TrialSpawnerState::WaitingForRewardEjection
                }
            }
            TrialSpawnerState::EjectingReward => {
                if game_time >= self.data.next_mob_spawns_at {
                    if let Some(player_id) = self.data.registered_players.iter().copied().next() {
                        self.data.registered_players.remove(&player_id);
                        let loot_table = self.active_config().pick_loot_table();
                        self.eject_reward(world, spawner_pos, loot_table.as_deref());
                        world.play_sound(
                            Sound::BlockTrialSpawnerEjectItem,
                            SoundCategory::Blocks,
                            &spawner_pos.to_f64(),
                        );
                        self.data.next_mob_spawns_at = game_time + 20;
                        TrialSpawnerState::EjectingReward
                    } else {
                        world.play_sound(
                            Sound::BlockTrialSpawnerCloseShutter,
                            SoundCategory::Blocks,
                            &spawner_pos.to_f64(),
                        );
                        self.data.next_mob_spawns_at = game_time + 20;
                        TrialSpawnerState::Cooldown
                    }
                } else {
                    TrialSpawnerState::EjectingReward
                }
            }
            TrialSpawnerState::Cooldown => {
                if !self.is_ominous {
                    self.try_detect_players(world, spawner_pos, current_state, game_time);
                    if self.is_ominous {
                        self.data.total_mobs_spawned = 0;
                        self.data.next_mob_spawns_at = 0;
                        return TrialSpawnerState::Active;
                    }
                }

                if game_time >= self.data.cooldown_ends_at {
                    self.data.reset();
                    if self.is_ominous {
                        self.remove_ominous(world, spawner_pos);
                    }
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    TrialSpawnerState::Cooldown
                }
            }
        }
    }

    pub fn override_entity_to_spawn(
        &mut self,
        entity_type: &'static EntityType,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) {
        self.data.reset();
        self.config = self.config.override_entity(entity_type);
        self.set_state(world, spawner_pos, TrialSpawnerState::Inactive);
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
}

impl BlockEntity for TrialSpawnerBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn tick(&self, world: &Arc<World>) {
        let block_id = world.get_block_state_id(&self.position);
        let block = world.get_block(&self.position);
        let is_ominous = if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            TrialSpawnerLikeProperties::from_state_id(block_id).ominous
        } else {
            false
        };

        let spawned = self
            .trial_spawner
            .lock()
            .ok()
            .and_then(|mut spawner| spawner.tick_server(world, self.position, is_ominous));
        if let Some(spawned) = spawned {
            world.emit_game_event_with_context(
                GameEvent::EntityPlace.name(),
                spawned.position.to_centered_f64(),
                &GameEventContext {
                    source_entity: Some(spawned.entity.as_ref()),
                },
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
            trial_spawner: Mutex::new(spawner),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Ok(spawner) = self.trial_spawner.lock() {
            spawner.store(nbt);
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        self.trial_spawner.try_lock().ok().map(|spawner| {
            let mut nbt = NbtCompound::new();
            spawner.store(&mut nbt);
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
            trial_spawner: Mutex::new(TrialSpawner::default()),
        }
    }

    #[must_use]
    pub fn with_config(position: BlockPos, config: TrialSpawnerFullConfig) -> Self {
        Self {
            position,
            trial_spawner: Mutex::new(TrialSpawner::new(config, PlayerDetector::default())),
        }
    }

    #[must_use]
    pub fn from_key(position: BlockPos, key: &TrialSpawnerKey) -> Self {
        Self::with_config(position, TrialSpawnerFullConfig::from_key(key))
    }

    pub fn set_entity_type(&self, entity_type: &'static EntityType, world: &Arc<World>) {
        if let Ok(mut spawner) = self.trial_spawner.lock() {
            spawner.override_entity_to_spawn(entity_type, world, self.position);
        }
    }

    pub fn set_trial_spawner_key(&self, key: &TrialSpawnerKey, world: &Arc<World>) {
        if let Ok(mut spawner) = self.trial_spawner.lock() {
            spawner.config = TrialSpawnerFullConfig::from_key(key);
            spawner.data.reset();
            spawner.set_state(world, self.position, TrialSpawnerState::Inactive);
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
