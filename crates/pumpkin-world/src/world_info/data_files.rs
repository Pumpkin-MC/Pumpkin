use std::{
    fs::{self, File},
    io::{BufWriter, Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use pumpkin_data::game_rules::{GameRule, GameRuleRegistry, GameRuleValue};
use pumpkin_nbt::{
    Nbt, compound::NbtCompound, deserializer::NbtReadHelperJava,
    nbt_compress::read_gzip_compound_tag, tag::NbtTag,
};
use pumpkin_util::math::vector2::Vector2;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::world_info::{
    LevelData, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldGenSettings, WorldInfoError,
};

// Vanilla ChunkMap.FORCED_TICKET_LEVEL is the entity-ticking level (31 in 26.4).
const FORCED_TICKET_LEVEL: i32 = 31;
const CHUNK_TICKETS_FILE: &str = "chunk_tickets.dat";
const RAIDS_FILE: &str = "raids.dat";
const MAP_INDEX_FILE: &str = "maps/last_id.dat";
pub const NO_MAP_ID: i32 = -1;
pub const MAP_COLORS_LEN: usize = 128 * 128;
pub const MAX_MAP_SCALE: i8 = 4;
const MAX_SAVED_DATA_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct DataFileRoot<T> {
    #[serde(rename = "data")]
    pub data: T,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WeatherData {
    #[serde(rename = "rain_time", default)]
    pub rain_time: i32,
    #[serde(rename = "raining", default)]
    pub raining: bool,
    #[serde(rename = "thundering", default)]
    pub thundering: bool,
    #[serde(rename = "thunder_time", default)]
    pub thunder_time: i32,
    #[serde(rename = "clear_weather_time", default)]
    pub clear_weather_time: i32,
    #[serde(rename = "DataVersion", default)]
    pub data_version: i32,
}

impl Default for WeatherData {
    fn default() -> Self {
        Self {
            rain_time: 0,
            raining: false,
            thundering: false,
            thunder_time: 0,
            clear_weather_time: -1,
            data_version: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WorldGenSettingsData {
    #[serde(flatten)]
    pub settings: WorldGenSettings,
    #[serde(rename = "DataVersion", default)]
    pub data_version: i32,
    #[serde(rename = "bonus_chest", default)]
    pub bonus_chest: bool,
    #[serde(rename = "generate_structures", default = "default_true")]
    pub generate_structures: bool,
}

const fn default_true() -> bool {
    true
}

impl WorldGenSettingsData {
    #[must_use]
    pub const fn new(settings: WorldGenSettings, data_version: i32) -> Self {
        Self {
            settings,
            data_version,
            bonus_chest: false,
            generate_structures: true,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct DimensionClock {
    pub total_ticks: i64,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WorldClocksData {
    pub clocks: std::collections::HashMap<String, DimensionClock>,
    pub data_version: i32,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WanderingTraderData {
    #[serde(rename = "spawn_delay", default = "default_wandering_trader_delay")]
    pub spawn_delay: i32,
    #[serde(rename = "spawn_chance", default = "default_wandering_trader_chance")]
    pub spawn_chance: i32,
    #[serde(rename = "DataVersion", default)]
    pub data_version: i32,
}

pub const DEFAULT_WANDERING_TRADER_SPAWN_DELAY: i32 = 24_000;
pub const DEFAULT_WANDERING_TRADER_SPAWN_CHANCE: i32 = 25;

#[must_use]
pub const fn default_wandering_trader_delay() -> i32 {
    DEFAULT_WANDERING_TRADER_SPAWN_DELAY
}
#[must_use]
pub const fn default_wandering_trader_chance() -> i32 {
    DEFAULT_WANDERING_TRADER_SPAWN_CHANCE
}

impl Default for WanderingTraderData {
    fn default() -> Self {
        Self {
            spawn_delay: default_wandering_trader_delay(),
            spawn_chance: default_wandering_trader_chance(),
            data_version: 0,
        }
    }
}

#[must_use]
pub fn minecraft_data_dir(level_folder: &Path) -> PathBuf {
    level_folder.join("data").join("minecraft")
}

/// Finds overworld data, keeping an existing root copy authoritative over Paper's layout.
pub(super) fn find_overworld_data_file(level_folder: &Path, name: &str) -> Option<PathBuf> {
    let root = minecraft_data_dir(level_folder).join(name);
    // An inspection error is not absence; let the reader report it rather than use stale data.
    match root.try_exists() {
        Ok(true) | Err(_) => return Some(root),
        Ok(false) => {}
    }

    let overworld = level_folder
        .join("dimensions")
        .join("minecraft")
        .join("overworld");
    let path = minecraft_data_dir(&overworld).join(name);
    match path.try_exists() {
        Ok(true) | Err(_) => Some(path),
        Ok(false) => None,
    }
}

/// Ensures the `<world>/data/minecraft/` directory exists.
pub fn ensure_minecraft_data_dir(level_folder: &Path) -> Result<PathBuf, WorldInfoError> {
    let dir = minecraft_data_dir(level_folder);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Reads weather from the root data directory, falling back to Paper's overworld directory.
///
/// Returns defaults if neither file exists or the selected file cannot be opened or decoded.
/// An unreadable root file remains authoritative; it does not trigger the Paper fallback.
pub fn read_weather(level_folder: &Path) -> WeatherData {
    let Some(path) = find_overworld_data_file(level_folder, "weather.dat") else {
        return WeatherData::default();
    };
    match File::open(&path) {
        Ok(f) => match read_gzip_compound_tag(f) {
            Ok(compound) => {
                let data_compound = compound.get_compound("data");
                let c = data_compound.as_ref().map_or(&compound, |v| v);
                WeatherData {
                    clear_weather_time: c.get_int("clear_weather_time").unwrap_or(0),
                    rain_time: c.get_int("rain_time").unwrap_or(0),
                    thunder_time: c.get_int("thunder_time").unwrap_or(0),
                    raining: c.get_bool("raining").unwrap_or(false),
                    thundering: c.get_bool("thundering").unwrap_or(false),
                    data_version: c.get_int("DataVersion").unwrap_or(0),
                }
            }
            Err(e) => {
                warn!("Failed to deserialize weather.dat, using defaults: {e}");
                WeatherData::default()
            }
        },
        Err(e) => {
            warn!("Failed to open weather.dat, using defaults: {e}");
            WeatherData::default()
        }
    }
}

pub fn write_weather(level_folder: &Path, data: &WeatherData) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("weather.dat");
    let file = File::create(&path)?;
    let mut data_comp = NbtCompound::new();
    data_comp.put_int("clear_weather_time", data.clear_weather_time);
    data_comp.put_int("rain_time", data.rain_time);
    data_comp.put_int("thunder_time", data.thunder_time);
    data_comp.put_bool("raining", data.raining);
    data_comp.put_bool("thundering", data.thundering);
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data.data_version);
    root.put_compound("data", data_comp);
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, BufWriter::new(file))
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

/// Reads persistent `/forceload` chunks for one dimension.
pub fn read_forced_chunks(dimension_folder: &Path) -> Vec<Vector2<i32>> {
    let path = minecraft_data_dir(dimension_folder).join(CHUNK_TICKETS_FILE);
    match read_ticket_storage(&path) {
        Ok(Some(root)) => match root
            .get_compound("data")
            .ok_or_else(|| {
                WorldInfoError::DeserializationError(
                    "chunk_tickets.dat has no data compound".to_string(),
                )
            })
            .and_then(ticket_list)
        {
            Ok(tickets) => tickets
                .iter()
                .filter_map(|tag| match tag {
                    NbtTag::Compound(ticket) if is_forced_ticket(ticket) => {
                        match ticket.get_int_array("chunk_pos") {
                            Some([x, z]) => Some(Vector2::new(*x, *z)),
                            _ => None,
                        }
                    }
                    _ => None,
                })
                .collect(),
            Err(error) => {
                warn!(
                    "Failed to read forced chunks from {}: {error}",
                    path.display()
                );
                Vec::new()
            }
        },
        Ok(None) => match migrate_legacy_forced_chunks(dimension_folder) {
            Ok(chunks) => chunks,
            Err(error) => {
                warn!("Failed to migrate forced chunks: {error}");
                Vec::new()
            }
        },
        Err(error) => {
            warn!(
                "Failed to read forced chunks from {}: {error}",
                path.display()
            );
            Vec::new()
        }
    }
}

fn read_ticket_storage(path: &Path) -> Result<Option<NbtCompound>, WorldInfoError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    read_gzip_compound_tag(file)
        .map(Some)
        .map_err(|error| WorldInfoError::DeserializationError(error.to_string()))
}

fn ticket_list(data: &NbtCompound) -> Result<&[NbtTag], WorldInfoError> {
    match data.get("tickets") {
        None => Ok(&[]),
        Some(NbtTag::List(tickets))
            if tickets.iter().all(|tag| matches!(tag, NbtTag::Compound(_))) =>
        {
            Ok(tickets)
        }
        _ => Err(WorldInfoError::DeserializationError(
            "chunk_tickets.dat has an invalid tickets list".to_string(),
        )),
    }
}

fn is_forced_ticket(ticket: &NbtCompound) -> bool {
    matches!(
        ticket.get_string("type"),
        Some("minecraft:forced" | "forced")
    )
}

fn migrate_legacy_forced_chunks(
    dimension_folder: &Path,
) -> Result<Vec<Vector2<i32>>, WorldInfoError> {
    let path = minecraft_data_dir(dimension_folder).join("forced_chunks.dat");
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let root = read_gzip_compound_tag(file)
        .map_err(|error| WorldInfoError::DeserializationError(error.to_string()))?;
    let chunks = root.get_list("chunks").ok_or_else(|| {
        WorldInfoError::DeserializationError("forced_chunks.dat has no chunks list".to_string())
    })?;
    let chunks: Vec<_> = chunks
        .iter()
        .map(|tag| match tag {
            NbtTag::IntArray(coords) if coords.len() == 2 => Ok(Vector2::new(coords[0], coords[1])),
            _ => Err(WorldInfoError::DeserializationError(
                "forced_chunks.dat has an invalid chunk position".to_string(),
            )),
        })
        .collect::<Result<_, _>>()?;

    write_forced_chunks(dimension_folder, chunks.iter().copied())?;
    if let Err(error) = fs::remove_file(&path) {
        warn!("Failed to remove migrated {}: {error}", path.display());
    }
    Ok(chunks)
}

/// Saves persistent `/forceload` chunks for one dimension.
pub fn write_forced_chunks(
    dimension_folder: &Path,
    chunks: impl IntoIterator<Item = Vector2<i32>>,
) -> Result<(), WorldInfoError> {
    let directory = ensure_minecraft_data_dir(dimension_folder)?;
    let path = directory.join(CHUNK_TICKETS_FILE);
    let temporary = directory.join("chunk_tickets.dat.tmp");
    let existing = read_ticket_storage(&path)?;
    let is_new = existing.is_none();
    let mut root = existing.unwrap_or_else(|| {
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
        root
    });
    let mut data = match root.get("data") {
        Some(NbtTag::Compound(data)) => data.clone(),
        None if is_new => NbtCompound::new(),
        _ => {
            return Err(WorldInfoError::DeserializationError(
                "chunk_tickets.dat has an invalid data compound".to_string(),
            ));
        }
    };
    let mut tickets = ticket_list(&data)?.to_vec();
    tickets.retain(|tag| !matches!(tag, NbtTag::Compound(ticket) if is_forced_ticket(ticket)));

    let mut forced_chunks: Vec<_> = chunks.into_iter().collect();
    forced_chunks.sort_unstable_by_key(|pos| (pos.x, pos.y));
    forced_chunks.dedup();
    for pos in forced_chunks {
        let mut ticket = NbtCompound::new();
        ticket.put("chunk_pos", NbtTag::IntArray(vec![pos.x, pos.y]));
        ticket.put_string("type", "minecraft:forced".to_string());
        ticket.put_int("level", FORCED_TICKET_LEVEL);
        tickets.push(NbtTag::Compound(ticket));
    }
    data.put_list("tickets", tickets);
    root.put_compound("data", data);

    let file = File::create(&temporary)?;
    let mut writer = BufWriter::new(file);
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, &mut writer)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    drop(writer);
    fs::rename(temporary, path)?;
    Ok(())
}

#[must_use]
pub fn json_to_nbt_tag(val: &serde_json::Value) -> NbtTag {
    match val {
        serde_json::Value::Null => NbtTag::End,
        serde_json::Value::Bool(b) => NbtTag::Byte(i8::from(*b)),
        serde_json::Value::Number(n) => n.as_i64().map_or_else(
            || n.as_f64().map_or(NbtTag::End, NbtTag::Double),
            |i| i32::try_from(i).map_or(NbtTag::Long(i), NbtTag::Int),
        ),
        serde_json::Value::String(s) => NbtTag::String(s.clone().into()),
        serde_json::Value::Array(arr) => NbtTag::List(arr.iter().map(json_to_nbt_tag).collect()),
        serde_json::Value::Object(map) => {
            let mut compound = NbtCompound::new();
            for (k, v) in map {
                compound.put(k, json_to_nbt_tag(v));
            }
            NbtTag::Compound(compound)
        }
    }
}

#[must_use]
pub fn nbt_tag_to_json(tag: &NbtTag) -> serde_json::Value {
    match tag {
        NbtTag::Byte(b) => serde_json::Value::Number((*b).into()),
        NbtTag::Short(s) => serde_json::Value::Number((*s).into()),
        NbtTag::Int(i) => serde_json::Value::Number((*i).into()),
        NbtTag::Long(l) => serde_json::Value::Number((*l).into()),
        NbtTag::Float(f) => serde_json::Number::from_f64(*f as f64)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        NbtTag::Double(d) => serde_json::Number::from_f64(*d)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        NbtTag::String(s) => serde_json::Value::String(s.to_string()),
        NbtTag::List(list) => serde_json::Value::Array(list.iter().map(nbt_tag_to_json).collect()),
        NbtTag::Compound(comp) => {
            let mut map = serde_json::Map::new();
            for (k, v) in &comp.child_tags {
                map.insert(k.to_string(), nbt_tag_to_json(v));
            }
            serde_json::Value::Object(map)
        }
        NbtTag::ByteArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|b| serde_json::Value::Number((*b).into()))
                .collect(),
        ),
        NbtTag::IntArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|i| serde_json::Value::Number((*i).into()))
                .collect(),
        ),
        NbtTag::LongArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|l| serde_json::Value::Number((*l).into()))
                .collect(),
        ),
        NbtTag::End => serde_json::Value::Null,
    }
}

#[must_use]
pub fn read_world_gen_settings(level_folder: &Path) -> Option<WorldGenSettings> {
    // Support world generation settings locations used by vanilla and Paper-derived 26.x worlds.
    let paths = [
        minecraft_data_dir(level_folder).join("world_gen_settings.dat"),
        level_folder
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("data")
            .join("minecraft")
            .join("world_gen_settings.dat"),
    ];

    for path in paths.iter().filter(|path| path.exists()) {
        if let Some(settings) = read_world_gen_settings_file(path) {
            return Some(settings);
        }
    }

    None
}

fn read_world_gen_settings_file(path: &Path) -> Option<WorldGenSettings> {
    match File::open(path) {
        Ok(f) => match read_gzip_compound_tag(f) {
            Ok(compound) => {
                let Some(c) = world_gen_settings_payload(&compound) else {
                    warn!("{} has no seed", path.display());
                    return None;
                };
                let seed = c.get_long("seed")?;
                let mut dimensions = std::collections::HashMap::new();
                if let Some(dims_comp) = c.get_compound("dimensions") {
                    for (dim_name, dim_tag) in &dims_comp.child_tags {
                        if let NbtTag::Compound(dim_c) = dim_tag {
                            let dim_type = dim_c.get_string("type").unwrap_or(dim_name).to_string();
                            if let Some(gen_c) = dim_c.get_compound("generator") {
                                let generator_type = gen_c
                                    .get_string("type")
                                    .unwrap_or("minecraft:noise")
                                    .to_string();
                                let settings = gen_c
                                    .get_string("settings")
                                    .map(|s| {
                                        crate::world_info::GeneratorSettings::Reference(
                                            s.to_string(),
                                        )
                                    })
                                    .or_else(|| {
                                        gen_c.get_compound("settings").map(|settings_c| {
                                            let json_val = nbt_tag_to_json(&NbtTag::Compound(
                                                settings_c.clone(),
                                            ));
                                            crate::world_info::GeneratorSettings::Compound(json_val)
                                        })
                                    });
                                let biome_source = gen_c.get_compound("biome_source").map(|bs_c| {
                                    let biome_type = bs_c
                                        .get_string("type")
                                        .unwrap_or("minecraft:multi_noise")
                                        .to_string();
                                    if let Some(preset) = bs_c.get_string("preset") {
                                        crate::world_info::BiomeSource::WithPreset {
                                            preset: preset.to_string(),
                                            biome_type,
                                        }
                                    } else if let Some(biome) = bs_c.get_string("biome") {
                                        crate::world_info::BiomeSource::Fixed {
                                            biome: biome.to_string(),
                                            biome_type,
                                        }
                                    } else {
                                        crate::world_info::BiomeSource::Simple { biome_type }
                                    }
                                });
                                dimensions.insert(
                                    dim_name.to_string(),
                                    crate::world_info::Dimension {
                                        generator: crate::world_info::Generator {
                                            settings,
                                            biome_source,
                                            generator_type,
                                        },
                                        dimension_type: dim_type,
                                    },
                                );
                            }
                        }
                    }
                }
                Some(WorldGenSettings { seed, dimensions })
            }
            Err(e) => {
                warn!("Failed to deserialize {}: {e}", path.display());
                None
            }
        },
        Err(e) => {
            warn!("Failed to open {}: {e}", path.display());
            None
        }
    }
}

fn world_gen_settings_payload(mut compound: &NbtCompound) -> Option<&NbtCompound> {
    loop {
        if compound.get_long("seed").is_some() {
            return Some(compound);
        }

        compound = compound
            .get_compound("data")
            .or_else(|| compound.get_compound("Data"))?;
    }
}

pub fn write_world_gen_settings(
    level_folder: &Path,
    settings: &WorldGenSettings,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("world_gen_settings.dat");
    let file = File::create(&path)?;
    let mut inner = NbtCompound::new();
    inner.put_int("DataVersion", data_version);
    inner.put_long("seed", settings.seed);
    inner.put_bool("generate_structures", true);
    inner.put_bool("bonus_chest", false);

    let mut dims_comp = NbtCompound::new();
    for (dim_name, dim) in &settings.dimensions {
        let mut dim_comp = NbtCompound::new();
        dim_comp.put_string("type", dim.dimension_type.clone());

        let mut gen_comp = NbtCompound::new();
        gen_comp.put_string("type", dim.generator.generator_type.clone());
        if let Some(s) = &dim.generator.settings {
            match s {
                crate::world_info::GeneratorSettings::Reference(r) => {
                    gen_comp.put_string("settings", r.clone());
                }
                crate::world_info::GeneratorSettings::Compound(json_val) => {
                    gen_comp.put("settings", json_to_nbt_tag(json_val));
                }
            }
        }
        if let Some(bs) = &dim.generator.biome_source {
            let mut bs_comp = NbtCompound::new();
            match bs {
                crate::world_info::BiomeSource::WithPreset { preset, biome_type } => {
                    bs_comp.put_string("preset", preset.clone());
                    bs_comp.put_string("type", biome_type.clone());
                }
                crate::world_info::BiomeSource::Fixed { biome, biome_type } => {
                    bs_comp.put_string("biome", biome.clone());
                    bs_comp.put_string("type", biome_type.clone());
                }
                crate::world_info::BiomeSource::Simple { biome_type } => {
                    bs_comp.put_string("type", biome_type.clone());
                }
            }
            gen_comp.put_compound("biome_source", bs_comp);
        }
        dim_comp.put_compound("generator", gen_comp);
        dims_comp.put_compound(dim_name, dim_comp);
    }
    inner.put_compound("dimensions", dims_comp);

    let mut root = NbtCompound::new();
    root.put_compound("data", inner);
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, BufWriter::new(file))
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

#[must_use]
pub fn game_rules_to_nbt(level: &LevelData, data_version: i32) -> NbtCompound {
    let mut inner = NbtCompound::new();
    for rule in GameRule::all() {
        if !level.is_game_rule_enabled(rule) {
            continue;
        }
        let key = format!("minecraft:{rule}");
        match level.game_rules.get(rule) {
            GameRuleValue::Bool(b) => inner.put(&key, NbtTag::Byte(i8::from(*b))),
            GameRuleValue::Int(i) => inner.put(&key, NbtTag::Int(*i as i32)),
        }
    }
    inner.put_int("DataVersion", data_version);

    let mut root = NbtCompound::new();
    root.put_compound("data", inner);
    root
}

pub fn game_rules_from_nbt(root: &NbtCompound) -> GameRuleRegistry {
    let mut registry = GameRuleRegistry::default();

    let Some(inner) = root.get_compound("data") else {
        warn!("game_rules.dat missing 'data' compound, using defaults");
        return registry;
    };

    for rule in GameRule::all() {
        let key = format!("minecraft:{rule}");
        match registry.get_mut(rule) {
            GameRuleValue::Bool(b) => {
                if let Some(v) = inner.get_byte(&key) {
                    *b = v != 0;
                }
            }
            GameRuleValue::Int(i) => {
                let Some(v) = inner.get_int(&key) else {
                    continue;
                };
                // Vanilla `Codec.intRange`: an out of range value keeps the default.
                if rule
                    .int_bounds()
                    .is_some_and(|(min, max)| !(min..=max).contains(&v))
                {
                    warn!("Game rule {key} value {v} is out of range, using the default");
                } else {
                    *i = i64::from(v);
                }
            }
        }
    }

    registry
}

/// Reads gamerules from the root data directory, falling back to Paper's overworld directory.
///
/// Missing or invalid rules retain their defaults. File access or decoding failures also
/// return defaults rather than falling back from an unreadable root file to a Paper copy.
pub fn read_game_rules(level_folder: &Path) -> GameRuleRegistry {
    let Some(path) = find_overworld_data_file(level_folder, "game_rules.dat") else {
        return GameRuleRegistry::default();
    };

    match File::open(&path) {
        Ok(f) => match read_gzip_compound_tag(f) {
            Ok(compound) => game_rules_from_nbt(&compound),
            Err(e) => {
                warn!("Failed to parse game_rules.dat: {e}");
                GameRuleRegistry::default()
            }
        },
        Err(e) => {
            warn!("Failed to open game_rules.dat: {e}");
            GameRuleRegistry::default()
        }
    }
}

pub fn write_game_rules(
    level_folder: &Path,
    level: &LevelData,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("game_rules.dat");

    let compound = game_rules_to_nbt(level, data_version);
    let file = File::create(&path)?;

    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(compound, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

pub fn read_world_clocks(level_folder: &Path) -> WorldClocksData {
    let path = minecraft_data_dir(level_folder).join("world_clocks.dat");
    if !path.exists() {
        return WorldClocksData::default();
    }

    match File::open(&path) {
        Ok(f) => match read_gzip_compound_tag(f) {
            Ok(compound) => world_clocks_from_nbt(&compound),
            Err(e) => {
                warn!("Failed to parse world_clocks.dat: {e}");
                WorldClocksData::default()
            }
        },
        Err(e) => {
            warn!("Failed to open world_clocks.dat: {e}");
            WorldClocksData::default()
        }
    }
}

fn world_clocks_from_nbt(root: &NbtCompound) -> WorldClocksData {
    let mut result = WorldClocksData::default();

    let Some(inner) = root.get_compound("data") else {
        return result;
    };

    result.data_version = inner.get_int("DataVersion").unwrap_or(0);

    for (key, tag) in &inner.child_tags {
        if key.as_ref() == "DataVersion" {
            continue;
        }
        if let NbtTag::Compound(dim_compound) = tag {
            let total_ticks = dim_compound.get_long("total_ticks").unwrap_or(0);
            result
                .clocks
                .insert(key.to_string(), DimensionClock { total_ticks });
        }
    }

    result
}

pub fn write_world_clocks(
    level_folder: &Path,
    clocks: &WorldClocksData,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("world_clocks.dat");

    let mut inner = NbtCompound::new();
    for (dim_name, clock) in &clocks.clocks {
        let mut dim_compound = NbtCompound::new();
        dim_compound.put_long("total_ticks", clock.total_ticks);
        inner.put_compound(dim_name, dim_compound);
    }
    inner.put_int("DataVersion", clocks.data_version);

    let mut root = NbtCompound::new();
    root.put_compound("data", inner);

    let file = File::create(&path)?;

    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

/// Reads trader spawn settings, preferring root data over Paper's overworld copy.
///
/// Accepts current and legacy field names in wrapped or unwrapped payloads. Missing data
/// and file access or decoding failures use defaults without bypassing an existing root file.
pub fn read_wandering_trader(level_folder: &Path) -> WanderingTraderData {
    let Some(path) = find_overworld_data_file(level_folder, "wandering_trader.dat") else {
        return WanderingTraderData::default();
    };
    match File::open(&path) {
        Ok(f) => match read_gzip_compound_tag(f) {
            Ok(compound) => {
                let data_compound = compound.get_compound("data");
                let c = data_compound.as_ref().map_or(&compound, |v| v);
                let data_version = compound
                    .get_int("DataVersion")
                    .or_else(|| c.get_int("DataVersion"))
                    .unwrap_or(0);
                WanderingTraderData {
                    spawn_delay: c
                        .get_int("spawn_delay")
                        .or_else(|| c.get_int("WanderingTraderSpawnDelay"))
                        .unwrap_or(24_000),
                    spawn_chance: c
                        .get_int("spawn_chance")
                        .or_else(|| c.get_int("WanderingTraderSpawnChance"))
                        .unwrap_or(25),
                    data_version,
                }
            }
            Err(e) => {
                warn!("Failed to deserialize wandering_trader.dat, using defaults: {e}");
                WanderingTraderData::default()
            }
        },
        Err(e) => {
            warn!("Failed to open wandering_trader.dat, using defaults: {e}");
            WanderingTraderData::default()
        }
    }
}

pub fn write_wandering_trader(
    level_folder: &Path,
    data: &WanderingTraderData,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("wandering_trader.dat");
    let file = File::create(&path)?;
    let mut data_comp = NbtCompound::new();
    data_comp.put_int("spawn_delay", data.spawn_delay);
    data_comp.put_int("spawn_chance", data.spawn_chance);
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data.data_version);
    root.put_compound("data", data_comp);
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, BufWriter::new(file))
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

pub fn write_custom_boss_events_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("custom_boss_events.dat");
    if path.exists() {
        return Ok(());
    }

    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", NbtCompound::new());

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

/// Creates an empty root scheduled-events file only when neither supported layout has one.
///
/// Preserves imported events without loading or executing them. A path inspection error
/// also prevents stub creation so potentially existing events are not shadowed.
///
/// # Errors
/// Returns an error if directory creation, file creation, or NBT serialization fails.
pub fn write_scheduled_events_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    // Until events can be loaded, do not shadow imported events with an empty root file.
    if find_overworld_data_file(level_folder, "scheduled_events.dat").is_some() {
        return Ok(());
    }
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("scheduled_events.dat");

    let mut inner = NbtCompound::new();
    inner.put("events", NbtTag::List(vec![]));
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", inner);

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

pub fn write_random_sequences_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("random_sequences.dat");
    if path.exists() {
        return Ok(());
    }

    let mut inner = NbtCompound::new();
    inner.put_int("salt", 0);
    inner.put_compound("sequences", NbtCompound::new());
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", inner);

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

pub fn write_scoreboard_stub(level_folder: &Path, data_version: i32) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("scoreboard.dat");
    if path.exists() {
        return Ok(());
    }

    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", NbtCompound::new());

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

pub fn write_stopwatches_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("stopwatches.dat");
    if path.exists() {
        return Ok(());
    }

    let mut inner = NbtCompound::new();
    inner.put_compound("stopwatches", NbtCompound::new());
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", inner);

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

#[derive(Clone, PartialEq, Debug)]
pub struct RaidSaveEntry {
    pub id: i32,
    pub started: bool,
    pub active: bool,
    pub ticks_active: i64,
    pub raid_omen_level: i32,
    pub groups_spawned: i32,
    pub cooldown_ticks: i32,
    pub post_raid_ticks: i32,
    pub total_health: f32,
    pub group_count: i32,
    pub status: String,
    pub center: [i32; 3],
    pub heroes_of_the_village: Vec<uuid::Uuid>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct RaidsData {
    pub raids: Vec<RaidSaveEntry>,
    pub next_id: i32,
    pub tick: i32,
}

impl Default for RaidsData {
    fn default() -> Self {
        Self {
            raids: Vec::new(),
            next_id: 1,
            tick: 0,
        }
    }
}

const fn uuid_to_int_array(uuid: uuid::Uuid) -> [i32; 4] {
    let bits = uuid.as_u128();
    [
        (bits >> 96) as i32,
        (bits >> 64) as i32,
        (bits >> 32) as i32,
        bits as i32,
    ]
}

fn int_array_to_uuid(arr: &[i32]) -> Option<uuid::Uuid> {
    if arr.len() != 4 {
        return None;
    }
    let bits = (u128::from(arr[0] as u32) << 96)
        | (u128::from(arr[1] as u32) << 64)
        | (u128::from(arr[2] as u32) << 32)
        | u128::from(arr[3] as u32);
    Some(uuid::Uuid::from_u128(bits))
}

fn parse_raid_entry(compound: &NbtCompound) -> Option<RaidSaveEntry> {
    let center = match compound.get_int_array("center") {
        Some([x, y, z]) => [*x, *y, *z],
        _ => return None,
    };
    let heroes_of_the_village = compound
        .get_list("heroes_of_the_village")
        .map(|list| {
            list.iter()
                .filter_map(|tag| match tag {
                    NbtTag::IntArray(arr) => int_array_to_uuid(arr),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    Some(RaidSaveEntry {
        id: compound.get_int("id")?,
        started: compound.get_bool("started")?,
        active: compound.get_bool("active")?,
        ticks_active: compound.get_long("ticks_active")?,
        raid_omen_level: compound.get_int("raid_omen_level")?,
        groups_spawned: compound.get_int("groups_spawned")?,
        cooldown_ticks: compound.get_int("cooldown_ticks")?,
        post_raid_ticks: compound.get_int("post_raid_ticks")?,
        total_health: compound.get_float("total_health")?,
        group_count: compound.get_int("group_count")?,
        status: compound.get_string("status")?.to_string(),
        center,
        heroes_of_the_village,
    })
}

fn read_saved_data_root(mut file: File) -> Result<NbtCompound, WorldInfoError> {
    let mut header = [0u8; 2];
    let read_len = file.read(&mut header)?;
    file.seek(SeekFrom::Start(0))?;
    if read_len == 2 && header == [0x1f, 0x8b] {
        read_gzip_compound_tag(file)
            .map_err(|error| WorldInfoError::DeserializationError(error.to_string()))
    } else {
        let mut buf = Vec::new();
        file.take(MAX_SAVED_DATA_BYTES).read_to_end(&mut buf)?;
        let mut reader = NbtReadHelperJava::new(Cursor::new(buf));
        let nbt = Nbt::read(&mut reader)
            .map_err(|error| WorldInfoError::DeserializationError(error.to_string()))?;
        Ok(nbt.root_tag)
    }
}

pub fn read_saved_data(
    dimension_folder: &Path,
    name: &str,
) -> Result<Option<NbtCompound>, WorldInfoError> {
    let path = minecraft_data_dir(dimension_folder).join(name);
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let root = read_saved_data_root(file)?;
    let data = root
        .get_compound("data")
        .ok_or_else(|| WorldInfoError::DeserializationError("missing 'data' compound".into()))?;
    Ok(Some(data.clone()))
}

fn get_lenient_i32(compound: &NbtCompound, key: &str) -> Option<i32> {
    match compound.get(key)? {
        NbtTag::Byte(v) => Some(i32::from(*v)),
        NbtTag::Short(v) => Some(i32::from(*v)),
        NbtTag::Int(v) => Some(*v),
        NbtTag::Long(v) => Some(*v as i32),
        _ => None,
    }
}

fn get_lenient_i8(compound: &NbtCompound, key: &str) -> Option<i8> {
    match compound.get(key)? {
        NbtTag::Byte(v) => Some(*v),
        NbtTag::Short(v) => Some(*v as i8),
        NbtTag::Int(v) => Some(*v as i8),
        NbtTag::Long(v) => Some(*v as i8),
        _ => None,
    }
}

fn get_lenient_bool(compound: &NbtCompound, key: &str) -> Option<bool> {
    get_lenient_i32(compound, key).map(|v| v != 0)
}

#[derive(Clone, PartialEq, Debug)]
pub struct MapBannerSaveData {
    pub pos: [i32; 3],
    pub color: String,
    pub name: Option<NbtTag>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MapFrameSaveData {
    pub pos: [i32; 3],
    pub rotation: i32,
    pub entity_id: i32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct MapSavedData {
    pub dimension: String,
    pub center_x: i32,
    pub center_z: i32,
    pub scale: i8,
    pub colors: Box<[u8; MAP_COLORS_LEN]>,
    pub tracking_position: bool,
    pub unlimited_tracking: bool,
    pub locked: bool,
    pub banners: Vec<MapBannerSaveData>,
    pub frames: Vec<MapFrameSaveData>,
}

/// Reads the last allocated map ID from `data/minecraft/maps/last_id.dat` (vanilla `MapIndex.CODEC`).
pub fn read_map_index(level_folder: &Path) -> Result<Option<i32>, WorldInfoError> {
    let Some(data) = read_saved_data(level_folder, MAP_INDEX_FILE)? else {
        return Ok(None);
    };
    Ok(Some(get_lenient_i32(&data, "map").unwrap_or(NO_MAP_ID)))
}

/// Saves the last allocated map ID to `data/minecraft/maps/last_id.dat` (vanilla `MapIndex.CODEC`).
pub fn write_map_index(level_folder: &Path, last_map_id: i32) -> Result<(), WorldInfoError> {
    let mut inner = NbtCompound::new();
    inner.put_int("map", last_map_id);
    write_saved_data(level_folder, MAP_INDEX_FILE, inner)
}

fn parse_block_pos_array(compound: &NbtCompound, key: &str) -> Option<[i32; 3]> {
    let pos = compound.get_int_array(key)?;
    if pos.len() != 3 {
        return None;
    }
    Some([pos[0], pos[1], pos[2]])
}

/// Reads one saved map from `data/minecraft/maps/<id>.dat` (vanilla `MapItemSavedData.CODEC`).
pub fn read_map_data(
    level_folder: &Path,
    map_id: i32,
) -> Result<Option<MapSavedData>, WorldInfoError> {
    let name = format!("maps/{map_id}.dat");
    let Some(data) = read_saved_data(level_folder, &name)? else {
        return Ok(None);
    };

    let dimension = data
        .get_string("dimension")
        .ok_or_else(|| WorldInfoError::DeserializationError("missing 'dimension'".into()))?
        .to_string();
    let center_x = get_lenient_i32(&data, "xCenter")
        .ok_or_else(|| WorldInfoError::DeserializationError("missing 'xCenter'".into()))?;
    let center_z = get_lenient_i32(&data, "zCenter")
        .ok_or_else(|| WorldInfoError::DeserializationError("missing 'zCenter'".into()))?;
    let scale = get_lenient_i8(&data, "scale")
        .unwrap_or(0)
        .clamp(0, MAX_MAP_SCALE);

    let mut colors = Box::new([0u8; MAP_COLORS_LEN]);
    if let Some(raw_colors) = data.get_byte_array("colors")
        && raw_colors.len() == MAP_COLORS_LEN
    {
        for (dst, src) in colors.iter_mut().zip(raw_colors.iter()) {
            *dst = *src as u8;
        }
    }

    let tracking_position = get_lenient_bool(&data, "trackingPosition").unwrap_or(true);
    let unlimited_tracking = get_lenient_bool(&data, "unlimitedTracking").unwrap_or(false);
    let locked = get_lenient_bool(&data, "locked").unwrap_or(false);

    let banners = data
        .get_list("banners")
        .map(|list| {
            list.iter()
                .filter_map(|tag| match tag {
                    NbtTag::Compound(compound) => {
                        let pos = parse_block_pos_array(compound, "pos")?;
                        let color = compound.get_string("color").unwrap_or("white").to_string();
                        let name = compound.get("name").cloned();
                        Some(MapBannerSaveData { pos, color, name })
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    let frames = data
        .get_list("frames")
        .map(|list| {
            list.iter()
                .filter_map(|tag| match tag {
                    NbtTag::Compound(compound) => {
                        let pos = parse_block_pos_array(compound, "pos")?;
                        let rotation = get_lenient_i32(compound, "rotation")?;
                        let entity_id = get_lenient_i32(compound, "entity_id")?;
                        Some(MapFrameSaveData {
                            pos,
                            rotation,
                            entity_id,
                        })
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(Some(MapSavedData {
        dimension,
        center_x,
        center_z,
        scale,
        colors,
        tracking_position,
        unlimited_tracking,
        locked,
        banners,
        frames,
    }))
}

/// Saves one map to `data/minecraft/maps/<id>.dat` (vanilla `MapItemSavedData.CODEC`).
pub fn write_map_data(
    level_folder: &Path,
    map_id: i32,
    data: &MapSavedData,
) -> Result<(), WorldInfoError> {
    let mut inner = NbtCompound::new();
    inner.put_string("dimension", data.dimension.clone());
    inner.put_int("xCenter", data.center_x);
    inner.put_int("zCenter", data.center_z);
    inner.put_byte("scale", data.scale.clamp(0, MAX_MAP_SCALE));

    let raw_colors: Vec<i8> = data.colors.iter().map(|&b| b as i8).collect();
    inner.put("colors", NbtTag::ByteArray(raw_colors.into_boxed_slice()));
    inner.put_bool("trackingPosition", data.tracking_position);
    inner.put_bool("unlimitedTracking", data.unlimited_tracking);
    inner.put_bool("locked", data.locked);

    let banners_list: Vec<NbtTag> = data
        .banners
        .iter()
        .map(|banner| {
            let mut compound = NbtCompound::new();
            compound.put("pos", NbtTag::IntArray(banner.pos.to_vec()));
            compound.put_string("color", banner.color.clone());
            if let Some(name) = &banner.name {
                compound.put("name", name.clone());
            }
            NbtTag::Compound(compound)
        })
        .collect();
    inner.put_list("banners", banners_list);

    let frames_list: Vec<NbtTag> = data
        .frames
        .iter()
        .map(|frame| {
            let mut compound = NbtCompound::new();
            compound.put("pos", NbtTag::IntArray(frame.pos.to_vec()));
            compound.put_int("rotation", frame.rotation);
            compound.put_int("entity_id", frame.entity_id);
            NbtTag::Compound(compound)
        })
        .collect();
    inner.put_list("frames", frames_list);

    let name = format!("maps/{map_id}.dat");
    write_saved_data(level_folder, &name, inner)
}

/// Reads persistent raids for one dimension from `data/minecraft/raids.dat` (vanilla `Raids.CODEC`).
#[must_use]
pub fn read_raids(dimension_folder: &Path) -> RaidsData {
    let data = match read_saved_data(dimension_folder, RAIDS_FILE) {
        Ok(Some(data)) => data,
        Ok(None) => return RaidsData::default(),
        Err(error) => {
            warn!(
                "Failed to load raids in {}: {error}",
                dimension_folder.display()
            );
            return RaidsData::default();
        }
    };
    let raids = data
        .get_list("raids")
        .map(|list| {
            list.iter()
                .filter_map(|tag| match tag {
                    NbtTag::Compound(compound) => parse_raid_entry(compound),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    RaidsData {
        raids,
        next_id: data.get_int("next_id").unwrap_or(1),
        tick: data.get_int("tick").unwrap_or(0),
    }
}

/// Saves persistent raids for one dimension to `data/minecraft/raids.dat` (vanilla `Raids.CODEC`).
pub fn write_raids(dimension_folder: &Path, data: &RaidsData) -> Result<(), WorldInfoError> {
    let mut raids_list = Vec::with_capacity(data.raids.len());
    for entry in &data.raids {
        let mut compound = NbtCompound::new();
        compound.put_int("id", entry.id);
        compound.put_bool("started", entry.started);
        compound.put_bool("active", entry.active);
        compound.put_long("ticks_active", entry.ticks_active);
        compound.put_int("raid_omen_level", entry.raid_omen_level);
        compound.put_int("groups_spawned", entry.groups_spawned);
        compound.put_int("cooldown_ticks", entry.cooldown_ticks);
        compound.put_int("post_raid_ticks", entry.post_raid_ticks);
        compound.put_float("total_health", entry.total_health);
        compound.put_int("group_count", entry.group_count);
        compound.put_string("status", entry.status.clone());
        compound.put("center", NbtTag::IntArray(entry.center.to_vec()));
        let heroes: Vec<NbtTag> = entry
            .heroes_of_the_village
            .iter()
            .map(|uuid| NbtTag::IntArray(uuid_to_int_array(*uuid).to_vec()))
            .collect();
        compound.put_list("heroes_of_the_village", heroes);
        raids_list.push(NbtTag::Compound(compound));
    }

    let mut inner = NbtCompound::new();
    inner.put_list("raids", raids_list);
    inner.put_int("next_id", data.next_id);
    inner.put_int("tick", data.tick);

    write_saved_data(dimension_folder, RAIDS_FILE, inner)
}

pub fn write_saved_data(
    dimension_folder: &Path,
    name: &str,
    inner: NbtCompound,
) -> Result<(), WorldInfoError> {
    let directory = ensure_minecraft_data_dir(dimension_folder)?;
    let path = directory.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = directory.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));

    let mut root = NbtCompound::new();
    root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
    root.put_compound("data", inner);

    let write_result = (|| -> Result<(), WorldInfoError> {
        let file = File::create(&temporary)?;
        let mut writer = BufWriter::new(file);
        pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, &mut writer)
            .map_err(|e| WorldInfoError::SerializationError(e.to_string()))?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raids_dat_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert_eq!(read_raids(dir.path()), RaidsData::default());

        let hero = uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_fedc_ba98_7654_3210);
        let saved = RaidsData {
            raids: vec![RaidSaveEntry {
                id: 3,
                started: true,
                active: true,
                ticks_active: 1234,
                raid_omen_level: 4,
                groups_spawned: 2,
                cooldown_ticks: 150,
                post_raid_ticks: 0,
                total_health: 96.5,
                group_count: 7,
                status: "ongoing".to_string(),
                center: [120, 65, -44],
                heroes_of_the_village: vec![hero],
            }],
            next_id: 4,
            tick: 9876,
        };
        write_raids(dir.path(), &saved)?;
        let loaded = read_raids(dir.path());
        assert_eq!(loaded, saved);
        Ok(())
    }

    #[test]
    fn map_index_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert_eq!(read_map_index(dir.path())?, None);

        write_map_index(dir.path(), 5)?;
        let path = dir.path().join("data/minecraft/maps/last_id.dat");
        assert!(path.exists());

        let root = read_gzip_compound_tag(File::open(&path)?)?;
        assert_eq!(
            root.get_int("DataVersion"),
            Some(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION)
        );
        assert_eq!(
            root.get_compound("data").and_then(|d| d.get_int("map")),
            Some(5)
        );
        assert_eq!(read_map_index(dir.path())?, Some(5));
        Ok(())
    }

    #[test]
    fn map_data_round_trip_and_vanilla_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert_eq!(read_map_data(dir.path(), 7)?, None);

        let mut colors = Box::new([0u8; MAP_COLORS_LEN]);
        colors[0] = 4;
        colors[129] = 200; // high bit set to verify i8 <-> u8 preservation
        colors[MAP_COLORS_LEN - 1] = 255;

        let saved = MapSavedData {
            dimension: "minecraft:the_nether".to_string(),
            center_x: -64,
            center_z: 192,
            scale: 2,
            colors,
            tracking_position: false,
            unlimited_tracking: true,
            locked: true,
            banners: vec![MapBannerSaveData {
                pos: [10, 64, -20],
                color: "red".to_string(),
                name: Some(NbtTag::String("Base".into())),
            }],
            frames: vec![MapFrameSaveData {
                pos: [12, 65, -20],
                rotation: 90,
                entity_id: 42,
            }],
        };

        write_map_data(dir.path(), 7, &saved)?;
        let path = dir.path().join("data/minecraft/maps/7.dat");
        assert!(path.exists());

        let root = read_gzip_compound_tag(File::open(&path)?)?;
        assert_eq!(
            root.get_int("DataVersion"),
            Some(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION)
        );
        let inner = root.get_compound("data").unwrap();
        assert_eq!(inner.get_string("dimension"), Some("minecraft:the_nether"));
        assert_eq!(inner.get_int("xCenter"), Some(-64));
        assert_eq!(inner.get_int("zCenter"), Some(192));
        assert_eq!(inner.get_byte("scale"), Some(2));
        assert_eq!(inner.get_bool("trackingPosition"), Some(false));
        assert_eq!(inner.get_bool("unlimitedTracking"), Some(true));
        assert_eq!(inner.get_bool("locked"), Some(true));

        let loaded = read_map_data(dir.path(), 7)?.unwrap();
        assert_eq!(loaded, saved);

        // Verify uncompressed NBT fallback, vanilla defaults, scale clamping, and invalid colors reset.
        let mut minimal_inner = NbtCompound::new();
        minimal_inner.put_string("dimension", "minecraft:overworld".to_string());
        minimal_inner.put_int("xCenter", 0);
        minimal_inner.put_int("zCenter", 0);
        minimal_inner.put_byte("scale", 9);
        minimal_inner.put(
            "colors",
            NbtTag::ByteArray(vec![1i8, 2, 3].into_boxed_slice()),
        );
        let mut minimal_root = NbtCompound::new();
        minimal_root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
        minimal_root.put_compound("data", minimal_inner);
        let uncompressed_path = dir.path().join("data/minecraft/maps/9.dat");
        let mut file = File::create(&uncompressed_path)?;
        Nbt::new(String::new(), minimal_root).write_to_writer(&mut file)?;

        let minimal_loaded = read_map_data(dir.path(), 9)?.unwrap();
        assert_eq!(minimal_loaded.scale, MAX_MAP_SCALE);
        assert!(minimal_loaded.tracking_position);
        assert!(!minimal_loaded.unlimited_tracking);
        assert!(!minimal_loaded.locked);
        assert!(minimal_loaded.colors.iter().all(|&b| b == 0));
        Ok(())
    }
}
