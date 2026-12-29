use std::{
    hash::Hash,
    path::PathBuf,
    str::FromStr,
    sync::{
        RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use bytes::{Buf, BufMut, Bytes};
use pumpkin_data::{Block, BlockId, BlockStateId, biome::Biome, chunk::ChunkStatus, fluid::Fluid};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::resource_location::{FromResourceLocation, ResourceLocation, ToResourceLocation};
use rustc_hash::FxHashMap;

use crate::{
    chunk::{
        ChunkEntityData, ChunkReadingError, ChunkSerializingError,
        format::anvil::{SingleChunkDataSerializer, WORLD_DATA_VERSION},
        io::{Dirtiable, converter::ChunkConversionError, file_manager::PathFromLevelFolder},
    },
    generation::section_coords,
    level::LevelFolder,
    tick::{ScheduledTick, TickPriority, scheduler::ChunkTickScheduler},
    world_info::{MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, MINIMUM_SUPPORTED_WORLD_DATA_VERSION},
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;

use super::{
    ChunkData, ChunkHeightmaps, ChunkLight, ChunkParsingError, ChunkSections,
    palette::{BiomePalette, BlockPalette},
};
pub mod anvil;
pub mod linear;
pub mod pump;
mod zstd;

const PUMP_CHUNK_VERSION_NAMED_BIOMES: u8 = 3;
const BIOME_ID_COUNT: usize = u8::MAX as usize + 1;
pub(super) type PumpBiomeIds = [u8; BIOME_ID_COUNT];

fn read_pump_biome_names(
    buf: &mut &[u8],
    mut resolve: impl FnMut(u8, &str) -> Option<u8>,
) -> Result<PumpBiomeIds, ChunkParsingError> {
    let invalid =
        || ChunkParsingError::ErrorDeserializingChunk("Invalid Pump biome name table".into());
    let count = usize::from(buf.try_get_u16().map_err(|_| invalid())?);
    if count == 0 || count > BIOME_ID_COUNT {
        return Err(invalid());
    }

    let mut seen = [false; BIOME_ID_COUNT];
    let mut ids = std::array::from_fn(|id| id as u8);
    for _ in 0..count {
        let id = usize::from(buf.try_get_u8().map_err(|_| invalid())?);
        let len = usize::from(buf.try_get_u16().map_err(|_| invalid())?);
        if len == 0 || buf.remaining() < len || std::mem::replace(&mut seen[id], true) {
            return Err(invalid());
        }
        let name = std::str::from_utf8(&buf[..len]).map_err(|_| invalid())?;
        buf.advance(len);
        ids[id] = resolve(id as u8, name)
            .ok_or_else(|| ChunkParsingError::MissingCustomBiome(name.into()))?;
    }
    Ok(ids)
}

/// Root tags `internal_from_bytes` consumes or `internal_to_bytes` regenerates.
/// Everything else a chunk carries is data this server does not model, and it
/// rides through a load/save cycle untouched rather than being dropped.
const MODELLED_ROOT_TAGS: &[&str] = &[
    "DataVersion",
    "xPos",
    "yPos",
    "zPos",
    "Status",
    "status",
    "Heightmaps",
    "sections",
    "block_entities",
    "block_ticks",
    "fluid_ticks",
    "isLightOn",
    "InhabitedTime",
    "PumpkinCustomData",
    "BukkitValues",
    BLOCK_ENTITY_RECORDS_CHECKED_TAG,
];

fn preserved_root_tags(root_tag: &NbtCompound) -> NbtCompound {
    let mut preserved = NbtCompound::new();
    for (name, tag) in &root_tag.child_tags {
        if !MODELLED_ROOT_TAGS.contains(&&**name) {
            preserved.put(name, tag.clone());
        }
    }
    preserved
}

const LEGACY_BLOCK_ENTITY_LIMIT: usize = 65_536;
const DENSE_BLOCK_ENTITIES: u8 = 1 << 7;
const BLOCK_ENTITY_RECORDS_CHECKED: u8 = 1 << 6;
const BLOCK_ENTITY_RECORDS_CHECKED_TAG: &str = "PumpkinBlockEntityRecordsChecked";

impl SingleChunkDataSerializer for ChunkData {
    #[inline]
    fn from_bytes(bytes: &Bytes, pos: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        Self::internal_from_bytes(bytes, pos).map_err(ChunkReadingError::ParsingError)
    }

    #[inline]
    fn to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.internal_to_bytes()
    }

    #[inline]
    fn to_pump_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.internal_to_pump_bytes()
    }

    #[inline]
    fn position(&self) -> (i32, i32) {
        (self.x, self.z)
    }
}

impl PathFromLevelFolder for ChunkData {
    #[inline]
    fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf {
        folder.region_folder.join(file_name)
    }
}

impl Dirtiable for ChunkData {
    #[inline]
    fn mark_dirty(&self, flag: bool) {
        self.dirty.store(flag, Ordering::Relaxed);
    }

    #[inline]
    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }
}

/// The section stores `Y` as a byte, short, int or long depending on who wrote
/// the file. The datafixer writes ints. Reading only bytes would map every int
/// section to `Y = 0`, and they would overwrite each other.
fn section_y(section: &NbtCompound) -> i32 {
    use pumpkin_nbt::tag::NbtTag;

    match section.get("Y") {
        Some(NbtTag::Byte(value)) => i32::from(*value),
        Some(NbtTag::Short(value)) => i32::from(*value),
        Some(NbtTag::Int(value)) => *value,
        Some(NbtTag::Long(value)) => i32::try_from(*value).unwrap_or(0),
        _ => 0,
    }
}

/// What vanilla does when `yPos` is missing, for example after it upgrades a
/// world in place: the lowest section that stores biomes, and never above 0.
/// That gives `-4` in the Overworld and `0` in the Nether and End, which are
/// the section minimums of those dimensions.
fn lowest_biome_section_y(root_tag: &NbtCompound) -> Option<i32> {
    let sections = root_tag.get_list("sections")?;
    sections
        .iter()
        .filter_map(|tag| match tag {
            pumpkin_nbt::tag::NbtTag::Compound(compound)
                if compound.has("biomes") || compound.has("noise_biomes") =>
            {
                Some(section_y(compound))
            }
            _ => None,
        })
        .min()
        .map(|y| y.min(0))
}

fn extract_u16_array(tag: &pumpkin_nbt::tag::NbtTag) -> Option<Box<[BlockStateId]>> {
    match tag {
        pumpkin_nbt::tag::NbtTag::IntArray(arr) => Some(
            arr.iter()
                .map(|&x| BlockStateId::new_or_air(x as u16))
                .collect(),
        ),
        pumpkin_nbt::tag::NbtTag::ByteArray(arr) => Some(
            arr.iter()
                .map(|&x| BlockStateId::new_or_air(x as u16))
                .collect(),
        ),
        pumpkin_nbt::tag::NbtTag::LongArray(arr) => Some(
            arr.iter()
                .map(|&x| BlockStateId::new_or_air(x as u16))
                .collect(),
        ),
        pumpkin_nbt::tag::NbtTag::List(list) => {
            let ids: Box<[BlockStateId]> = list
                .iter()
                .map(|t| match t {
                    pumpkin_nbt::tag::NbtTag::Int(x) => BlockStateId::new_or_air(*x as u16),
                    pumpkin_nbt::tag::NbtTag::Short(x) => BlockStateId::new_or_air(*x as u16),
                    pumpkin_nbt::tag::NbtTag::Byte(x) => BlockStateId::new_or_air(*x as u16),
                    pumpkin_nbt::tag::NbtTag::Long(x) => BlockStateId::new_or_air(*x as u16),
                    pumpkin_nbt::tag::NbtTag::String(s) => {
                        let entry =
                            crate::generation::structure::template::PaletteEntry::new(s.to_string());
                        if let Some(state) =
                            crate::generation::structure::template::BlockStateResolver::resolve_simple(
                                &entry,
                            )
                        {
                            return state.id;
                        }
                        BlockStateId::AIR
                    }
                    pumpkin_nbt::tag::NbtTag::Compound(compound) => {
                        if let Ok(entry) =
                            crate::generation::structure::template::PaletteEntry::from_nbt_compound(
                                compound,
                            )
                            && let Some(state) =
                                crate::generation::structure::template::BlockStateResolver::resolve_simple(
                                    &entry,
                                )
                        {
                            return state.id;
                        }
                        BlockStateId::AIR
                    }
                    _ => BlockStateId::AIR,
                })
                .collect();
            Some(ids)
        }
        _ => None,
    }
}

fn extract_u8_array(
    tag: &pumpkin_nbt::tag::NbtTag,
) -> Result<Option<Box<[u8]>>, ChunkParsingError> {
    match tag {
        pumpkin_nbt::tag::NbtTag::ByteArray(arr) => {
            Ok(Some(arr.iter().map(|&x| x as u8).collect()))
        }
        pumpkin_nbt::tag::NbtTag::IntArray(arr) => Ok(Some(arr.iter().map(|&x| x as u8).collect())),
        pumpkin_nbt::tag::NbtTag::List(list) => {
            let mut bytes = Vec::with_capacity(list.len());
            for t in list {
                let id = match t {
                    pumpkin_nbt::tag::NbtTag::Byte(x) => *x as u8,
                    pumpkin_nbt::tag::NbtTag::Int(x) => *x as u8,
                    pumpkin_nbt::tag::NbtTag::Short(x) => *x as u8,
                    pumpkin_nbt::tag::NbtTag::String(s) => {
                        let name = s.strip_prefix("minecraft:").unwrap_or(s);
                        if let Some(biome) = pumpkin_data::biome::Biome::from_name(name) {
                            biome.id
                        } else if let Some(custom) = crate::biome::custom::id(s) {
                            custom
                        } else if s.contains(':') {
                            return Err(ChunkParsingError::MissingCustomBiome(Box::from(
                                s.as_ref(),
                            )));
                        } else {
                            0
                        }
                    }
                    _ => 0,
                };
                bytes.push(id);
            }
            Ok(Some(bytes.into_boxed_slice()))
        }
        _ => Ok(None),
    }
}

/// Vanilla `SavedTick.filterTickListForChunk`: a saved tick outside its chunk is dropped.
fn chunk_ticks<T: Hash + Eq + 'static>(
    ticks: Vec<ScheduledTick<&T>>,
    chunk: Vector2<i32>,
) -> ChunkTickScheduler<&T> {
    ticks
        .into_iter()
        .filter(|tick| tick.position.chunk_position() == chunk)
        .collect()
}

fn parse_scheduled_tick<T>(nbt: &pumpkin_nbt::compound::NbtCompound) -> Option<ScheduledTick<T>>
where
    T: FromResourceLocation,
{
    let x = nbt.get_int("x")?;
    let y = nbt.get_int("y")?;
    let z = nbt.get_int("z")?;
    let delay = nbt.get_int("t")?;
    let priority = TickPriority::by_value(nbt.get_int("p")?);
    let res_loc_str = nbt.get_string("i")?;
    let res_loc = ResourceLocation::from_str(res_loc_str).ok()?;
    let value = T::from_resource_location(&res_loc)?;
    Some(ScheduledTick {
        delay,
        priority,
        position: BlockPos::new(x, y, z),
        value,
    })
}

fn pump_block_entity_limit(section_count: usize) -> usize {
    // Keep the original allowance for older files with records outside their stored sections.
    LEGACY_BLOCK_ENTITY_LIMIT.max(section_count * BlockPalette::VOLUME)
}

/// Restores the sky sections a writer left out because they are uniformly lit. Everything above
/// the highest stored array is open sky; absent sections below it stay dark.
///
/// Mirrors vanilla `SkyLightSectionStorage::getLightValue`, which answers 15 above the top
/// section it holds data for. Nothing is stored below the world, so a chunk without any sky
/// array at all (the nether) is left untouched.
///
// TODO: vanilla also reconstructs an absent section *inside* the band, by repeating the bottom
// row of the nearest stored section above it (`SkyLightSectionStorage::createDataLayer` ->
// `repeatFirstLayer`). Pumpkin never writes that shape, so this only matters for imported
// vanilla saves whose band has a gap.
fn restore_open_sky(sky_lights: &mut [LightContainer]) {
    let Some(top) = sky_lights
        .iter()
        .rposition(|container| matches!(container, LightContainer::Full(_)))
    else {
        return;
    };

    for container in &mut sky_lights[top + 1..] {
        *container = LightContainer::Empty(15);
    }
}

/// The highest sky section the writer must store for `restore_open_sky` to rebuild the column:
/// the topmost section that isn't open sky, or the bottom one when every section is. `None` when
/// the whole column is dark, which reloads correctly without any array.
fn top_stored_sky_section(sky_lights: &[LightContainer]) -> Option<usize> {
    if sky_lights
        .iter()
        .all(|container| matches!(container, LightContainer::Empty(0)))
    {
        return None;
    }

    Some(
        sky_lights
            .iter()
            .rposition(|container| !matches!(container, LightContainer::Empty(15)))
            .unwrap_or(0),
    )
}

// Per-section light flags in the Pump format. A layer with neither flag is dark.
const PUMP_BLOCK_LIGHT_FULL: u8 = 1;
const PUMP_SKY_LIGHT_FULL: u8 = 1 << 1;
const PUMP_BLOCK_LIGHT_UNIFORM: u8 = 1 << 2;
const PUMP_SKY_LIGHT_UNIFORM: u8 = 1 << 3;

/// Current native `PCHK` chunk payload schema version (PUMP 1.1.0).
///
/// Every save writes this version, and legacy v1-v3 chunks are upgraded to it on startup.
/// Builds before PUMP 1.1 can't read v4, so rolling back needs a backup made before the upgrade.
/// Builds before signed tick delays misread a saved `t` outside 0..=255 (Pump clamps it, Anvil
/// wraps it) and fail on a tick list over 65536 entries, so the same applies to them.
/// A newer version is refused, so the stored chunk is not regenerated.
pub(crate) const PUMP_CHUNK_VERSION: u8 = 4;

const PUMP_HEIGHTMAP_WORLD_SURFACE: u8 = 0;
const PUMP_HEIGHTMAP_MOTION_BLOCKING: u8 = 4;
const PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES: u8 = 5;

const PUMP_MAX_STRING_BYTES: usize = 1024;
const PUMP_MAX_BLOCK_PROPERTIES: usize = 64;
const PUMP_MAX_HEIGHTMAPS: usize = 16;
const PUMP_MAX_HEIGHTMAP_LONGS: usize = 256;

fn write_pump_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.put_u16(bytes.len() as u16);
    out.extend_from_slice(bytes);
}

fn write_pump_resource_location(out: &mut Vec<u8>, name: &str) {
    if name.contains(':') {
        write_pump_str(out, name);
    } else {
        let len = "minecraft:".len() + name.len();
        out.put_u16(len as u16);
        out.extend_from_slice(b"minecraft:");
        out.extend_from_slice(name.as_bytes());
    }
}

fn read_pump_str<'a>(buf: &mut &'a [u8], what: &str) -> Result<&'a str, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
            "Unexpected EOF reading {what} length"
        )));
    }
    let len = buf.get_u16() as usize;
    if len > PUMP_MAX_STRING_BYTES || buf.remaining() < len {
        return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
            "Invalid {what} length {len}"
        )));
    }
    let raw = &buf[..len];
    buf.advance(len);
    if raw.contains(&0) {
        return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
            "Null byte in {what}"
        )));
    }
    std::str::from_utf8(raw).map_err(|err| {
        ChunkParsingError::ErrorDeserializingChunk(format!("Invalid UTF-8 in {what}: {err}"))
    })
}

fn read_pump_v4_block_state_table(buf: &mut &[u8]) -> Result<Vec<BlockStateId>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading block state table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_pump_str(buf, "block state name")?;
        if !buf.has_remaining() {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading block property count".into(),
            ));
        }
        let prop_count = buf.get_u8() as usize;
        if prop_count > PUMP_MAX_BLOCK_PROPERTIES {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Block property count {prop_count} exceeds maximum {PUMP_MAX_BLOCK_PROPERTIES}"
            )));
        }
        let block = Block::from_name(name).unwrap_or(&Block::AIR);
        let mut state_id = block.default_state.id;
        for _ in 0..prop_count {
            let key = read_pump_str(buf, "block property key")?;
            let value = read_pump_str(buf, "block property value")?;
            if let Ok(prop) = block.parse_property(key, value)
                && let Some(next) = block.with_property(state_id, prop)
            {
                state_id = next;
            }
        }
        table.push(state_id);
    }
    Ok(table)
}

fn read_pump_v4_biome_table(
    buf: &mut &[u8],
    mut resolve: impl FnMut(u8, &str) -> Option<u8>,
) -> Result<Vec<u8>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading biome table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    let mut next_custom_id = u8::MAX;
    for _ in 0..count {
        let name = read_pump_str(buf, "biome name")?;
        let key = name.strip_prefix("minecraft:").unwrap_or(name);
        let id = if let Some(biome) = Biome::from_name(key) {
            biome.id
        } else {
            while Biome::from_id(next_custom_id).is_some() && next_custom_id > 0 {
                next_custom_id -= 1;
            }
            if let Some(custom) = resolve(next_custom_id, name) {
                next_custom_id = next_custom_id.saturating_sub(1);
                custom
            } else if name.contains(':') {
                return Err(ChunkParsingError::MissingCustomBiome(name.into()));
            } else {
                0
            }
        };
        table.push(id);
    }
    Ok(table)
}

fn read_pump_v4_block_table(
    buf: &mut &[u8],
) -> Result<Vec<Option<&'static Block>>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading block tick table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_pump_str(buf, "block tick target")?;
        table.push(Block::from_name(name));
    }
    Ok(table)
}

fn read_pump_v4_fluid_table(
    buf: &mut &[u8],
) -> Result<Vec<Option<&'static Fluid>>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading fluid tick table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_pump_str(buf, "fluid tick target")?;
        let key = name.strip_prefix("minecraft:").unwrap_or(name);
        table.push(Fluid::from_registry_key(key));
    }
    Ok(table)
}

/// How one light layer of a section is stored in the Pump format.
enum PumpLight<'a> {
    Full(&'a [u8]),
    /// A single nonzero level, stored as one byte.
    Uniform(u8),
    Dark,
}

fn pump_light_payload(container: Option<&LightContainer>) -> PumpLight<'_> {
    match container {
        Some(LightContainer::Full(data)) if data.len() == LightContainer::ARRAY_SIZE => {
            PumpLight::Full(data)
        }
        Some(LightContainer::Empty(level)) if *level != 0 => PumpLight::Uniform(*level),
        _ => PumpLight::Dark,
    }
}

fn read_pump_light(
    buf: &mut &[u8],
    light_flags: u8,
    full_flag: u8,
    uniform_flag: u8,
    what: &str,
) -> Result<LightContainer, ChunkParsingError> {
    if light_flags & full_flag != 0 {
        if buf.remaining() < LightContainer::ARRAY_SIZE {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Unexpected EOF reading {what}"
            )));
        }
        let data: Box<[u8]> = buf[..LightContainer::ARRAY_SIZE].into();
        buf.advance(LightContainer::ARRAY_SIZE);
        Ok(LightContainer::Full(data))
    } else if light_flags & uniform_flag != 0 {
        if !buf.has_remaining() {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Unexpected EOF reading {what}"
            )));
        }
        let level = buf.get_u8();
        if level > 15 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Invalid {what} level {level}"
            )));
        }
        Ok(LightContainer::Empty(level))
    } else {
        Ok(LightContainer::Empty(0))
    }
}
fn parse_chunk_status(status: &str) -> ChunkStatus {
    match status {
        "minecraft:structure_starts" => ChunkStatus::StructureStarts,
        "minecraft:structure_references" => ChunkStatus::StructureReferences,
        "minecraft:noise_biomes" => ChunkStatus::NoiseBiomes,
        "minecraft:biomes" => ChunkStatus::Biomes,
        "minecraft:terrain" | "minecraft:noise" | "minecraft:surface" | "minecraft:carvers" => {
            ChunkStatus::Terrain
        }
        "minecraft:features" => ChunkStatus::Features,
        "minecraft:initialize_light" => ChunkStatus::InitializeLight,
        "minecraft:light" => ChunkStatus::Light,
        "minecraft:spawn" => ChunkStatus::Spawn,
        "minecraft:full" => ChunkStatus::Full,
        _ => ChunkStatus::Empty,
    }
}

fn parse_nbt_to_chunk_status(nbt: &NbtCompound) -> ChunkStatus {
    let read_status = |key: &str| {
        let mut status = nbt.get_string(key).unwrap_or("minecraft:empty");
        if status == "minecraft:noise_biomes"
            && let Some(target) = nbt
                .get_compound("retrogen")
                .and_then(|r| r.get_string("target_status"))
        {
            status = target;
        }
        parse_chunk_status(status)
    };

    // Older Pumpkin builds could save partial progress alongside a completed vanilla chunk.
    let legacy = read_status("Status");
    let current = read_status("status");
    if legacy == ChunkStatus::Empty || current == ChunkStatus::Full {
        current
    } else {
        legacy
    }
}

fn check_chunk_data_version(data_version: i32) -> Result<(), ChunkParsingError> {
    if (MINIMUM_SUPPORTED_WORLD_DATA_VERSION..=MAXIMUM_SUPPORTED_WORLD_DATA_VERSION)
        .contains(&data_version)
    {
        Ok(())
    } else {
        Err(ChunkParsingError::UnsupportedDataVersion(data_version))
    }
}

impl ChunkData {
    #[allow(clippy::too_many_lines)]
    pub fn internal_from_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Self, ChunkParsingError> {
        if chunk_data.starts_with(&pump::PUMP_CHUNK_MAGIC) {
            return Self::internal_from_pump_bytes(chunk_data, position);
        }

        let is_named = chunk_data.len() >= 3
            && chunk_data[0] == 0x0a
            && chunk_data[1] == 0x00
            && chunk_data[2] == 0x00;

        let mut cursor = std::io::Cursor::new(chunk_data);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let nbt = if is_named {
            pumpkin_nbt::Nbt::read(&mut reader)
        } else {
            pumpkin_nbt::Nbt::read_unnamed(&mut reader)
        }
        .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?;

        let mut root_tag = nbt.root_tag;

        let data_version = root_tag.get_int("DataVersion").ok_or_else(|| {
            ChunkParsingError::ErrorDeserializingChunk("Missing DataVersion".to_string())
        })?;
        check_chunk_data_version(data_version)?;
        let upgraded = data_version < WORLD_DATA_VERSION
            && pumpkin_datafix::update_to_current(
                pumpkin_datafix::DataFixType::Chunk,
                &mut root_tag,
                data_version,
                &pumpkin_datafix::FixContext::default(),
            );

        let x_pos = root_tag.get_int("xPos").ok_or_else(|| {
            ChunkParsingError::ErrorDeserializingChunk("Missing xPos".to_string())
        })?;
        let z_pos = root_tag.get_int("zPos").ok_or_else(|| {
            ChunkParsingError::ErrorDeserializingChunk("Missing zPos".to_string())
        })?;

        if x_pos != position.x || z_pos != position.y {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Expected data for chunk {},{} but got it for {},{}!",
                position.x, position.y, x_pos, z_pos,
            )));
        }

        // Vanilla omits yPos when it upgrades a world in place. It uses the
        // dimension minimum for such chunks, which is the lowest section that
        // stores biomes. Do the same instead of rejecting the chunk.
        let min_y_section = match root_tag.get_int("yPos") {
            Some(y_pos) => y_pos,
            None => lowest_biome_section_y(&root_tag).ok_or_else(|| {
                ChunkParsingError::ErrorDeserializingChunk("Missing yPos".to_string())
            })?,
        };

        // Section indices are bytes in this format, and the loops below already
        // treat them as such. Reject a yPos outside that range instead of
        // truncating it, because the untruncated value sizes the vectors below.
        let Ok(min_y_section) = i8::try_from(min_y_section) else {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "yPos {min_y_section} is outside the range of a section index"
            )));
        };

        let mut max_y_section = min_y_section;
        if let Some(sections_list) = root_tag.get_list("sections") {
            for section_tag in sections_list {
                if let pumpkin_nbt::tag::NbtTag::Compound(section_compound) = section_tag {
                    let y = section_y(section_compound) as i8;
                    if y > max_y_section {
                        max_y_section = y;
                    }
                }
            }
        }

        let section_count =
            (i32::from(max_y_section) - i32::from(min_y_section) + 1).max(0) as usize;
        let mut block_lights = vec![LightContainer::Empty(0); section_count];
        let mut sky_lights = vec![LightContainer::Empty(0); section_count];
        let mut block_palettes = vec![BlockPalette::default(); section_count];
        let mut biome_palettes = vec![BiomePalette::default(); section_count];

        if let Some(sections_list) = root_tag.get_list("sections") {
            for section_tag in sections_list {
                if let pumpkin_nbt::tag::NbtTag::Compound(section_compound) = section_tag {
                    let y = section_y(section_compound);
                    let Ok(index) = usize::try_from(y.saturating_sub(i32::from(min_y_section)))
                    else {
                        continue;
                    };
                    if index >= section_count {
                        continue;
                    }

                    let block_light = section_compound
                        .get("BlockLight")
                        .and_then(|tag| tag.extract_byte_array())
                        .map(|arr| -> Box<[u8]> {
                            // SAFETY: `arr` is an `i8` slice (`&[i8]`). `u8` and `i8` have identical memory layout, alignment (1 byte), and lifetime.
                            unsafe {
                                Box::from(std::slice::from_raw_parts(
                                    arr.as_ptr().cast::<u8>(),
                                    arr.len(),
                                ))
                            }
                        });

                    let sky_light = section_compound
                        .get("SkyLight")
                        .and_then(|tag| tag.extract_byte_array())
                        .map(|arr| -> Box<[u8]> {
                            // SAFETY: `arr` is an `i8` slice (`&[i8]`). `u8` and `i8` have identical memory layout, alignment (1 byte), and lifetime.
                            unsafe {
                                Box::from(std::slice::from_raw_parts(
                                    arr.as_ptr().cast::<u8>(),
                                    arr.len(),
                                ))
                            }
                        });

                    // `Full` skips the length check `LightContainer::new` makes,
                    // and every reader indexes it up to `ARRAY_SIZE`, so a
                    // short array from disk is dropped instead of stored.
                    block_lights[index] = block_light
                        .filter(|data| data.len() == LightContainer::ARRAY_SIZE)
                        .map_or(LightContainer::Empty(0), LightContainer::Full);
                    sky_lights[index] = sky_light
                        .filter(|data| data.len() == LightContainer::ARRAY_SIZE)
                        .map_or(LightContainer::Empty(0), LightContainer::Full);

                    if let Some(bs_compound) = section_compound.get_compound("block_states") {
                        let data = bs_compound
                            .get_long_array("data")
                            .map(|arr| arr.to_vec().into_boxed_slice());
                        let palette = bs_compound
                            .get("palette")
                            .and_then(extract_u16_array)
                            .unwrap_or_else(|| vec![BlockStateId::AIR].into_boxed_slice());

                        block_palettes[index] =
                            BlockPalette::from_disk_nbt(ChunkSectionBlockStates { data, palette });
                    } else {
                        block_palettes[index] = BlockPalette::default();
                    }

                    if let Some(b_compound) = section_compound
                        .get_compound("biomes")
                        .or_else(|| section_compound.get_compound("noise_biomes"))
                    {
                        let data = b_compound
                            .get_long_array("data")
                            .map(|arr| arr.to_vec().into_boxed_slice());
                        let palette = b_compound
                            .get("palette")
                            .map(extract_u8_array)
                            .transpose()?
                            .flatten()
                            .unwrap_or_else(|| vec![0].into_boxed_slice());

                        biome_palettes[index] =
                            BiomePalette::from_disk_nbt(ChunkSectionBiomes { data, palette });
                    } else {
                        biome_palettes[index] = BiomePalette::default();
                    }
                }
            }
        }

        restore_open_sky(&mut sky_lights);

        // Assemble the LightEngine
        let light_engine = ChunkLight {
            block_light: block_lights.into_boxed_slice(),
            sky_light: sky_lights.into_boxed_slice(),
        };

        // Assemble the ChunkSections
        let min_y = section_coords::section_to_block(i32::from(min_y_section));
        let (random_tick_sections, randomly_ticking_mask) =
            ChunkSections::build_random_tick_sections_cache(&block_palettes);
        let section = ChunkSections {
            count: block_palettes.len(),
            block_sections: RwLock::new(block_palettes.into_boxed_slice()),
            random_tick_sections: RwLock::new(random_tick_sections),
            randomly_ticking_mask: crate::chunk::RandomTickMask::from_bits(randomly_ticking_mask),
            biome_sections: RwLock::new(biome_palettes.into_boxed_slice()),
            min_y,
            block_entity_records_checked: AtomicBool::new(
                root_tag.get_bool(BLOCK_ENTITY_RECORDS_CHECKED_TAG) == Some(true),
            ),
        };

        let heightmaps = root_tag.get_compound("Heightmaps").map_or(
            ChunkHeightmaps {
                world_surface: None,
                motion_blocking: None,
                motion_blocking_no_leaves: None,
            },
            // A heightmap of the wrong length is dropped rather than stored:
            // every reader indexes it by column and would run off the end.
            |h_compound| ChunkHeightmaps {
                world_surface: h_compound
                    .get_long_array("WORLD_SURFACE")
                    .filter(|a| a.len() == ChunkHeightmaps::LONGS)
                    .map(|a| a.to_vec().into_boxed_slice()),
                motion_blocking: h_compound
                    .get_long_array("MOTION_BLOCKING")
                    .filter(|a| a.len() == ChunkHeightmaps::LONGS)
                    .map(|a| a.to_vec().into_boxed_slice()),
                motion_blocking_no_leaves: h_compound
                    .get_long_array("MOTION_BLOCKING_NO_LEAVES")
                    .filter(|a| a.len() == ChunkHeightmaps::LONGS)
                    .map(|a| a.to_vec().into_boxed_slice()),
            },
        );
        let mut block_ticks = Vec::new();
        if let Some(list) = root_tag.get_list("block_ticks") {
            for tag in list {
                if let pumpkin_nbt::tag::NbtTag::Compound(compound) = tag
                    && let Some(tick) = parse_scheduled_tick::<&'static Block>(compound)
                {
                    block_ticks.push(tick);
                }
            }
        }

        let mut fluid_ticks = Vec::new();
        if let Some(list) = root_tag.get_list("fluid_ticks") {
            for tag in list {
                if let pumpkin_nbt::tag::NbtTag::Compound(compound) = tag
                    && let Some(tick) = parse_scheduled_tick::<&'static Fluid>(compound)
                {
                    fluid_ticks.push(tick);
                }
            }
        }

        let mut block_entities = FxHashMap::default();
        if let Some(list) = root_tag.get_list("block_entities") {
            for tag in list {
                if let pumpkin_nbt::tag::NbtTag::Compound(nbt) = tag
                    && let Some(x) = nbt.get_int("x")
                    && let Some(y) = nbt.get_int("y")
                    && let Some(z) = nbt.get_int("z")
                {
                    block_entities.insert(BlockPos::new(x, y, z), nbt.clone());
                }
            }
        }

        let light_correct = root_tag.get_bool("isLightOn").unwrap_or(false);
        let status = parse_nbt_to_chunk_status(&root_tag);
        let custom_data = root_tag
            .get_compound("PumpkinCustomData")
            .or_else(|| root_tag.get_compound("BukkitValues"))
            .cloned()
            .unwrap_or_default();

        let mut preserved_tags = preserved_root_tags(&root_tag);
        let generation_entities = crate::generation::entity::take(&mut preserved_tags);

        Ok(Self {
            section,
            heightmap: std::sync::Mutex::new(heightmaps),
            x: position.x,
            z: position.y,
            // Mark dirty when datafixer upgraded an older chunk so it saves at current version.
            dirty: AtomicBool::new(upgraded),
            block_ticks: chunk_ticks(block_ticks, position),
            fluid_ticks: chunk_ticks(fluid_ticks, position),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: std::sync::Mutex::new(block_entities),
            generation_entities: std::sync::Arc::new(std::sync::Mutex::new(generation_entities)),
            light_engine: std::sync::Mutex::new(light_engine),
            light_populated: AtomicBool::new(light_correct),
            status,
            blending_data: None,
            inhabited_time: AtomicU64::new(root_tag.get_long("InhabitedTime").unwrap_or(0) as u64),
            custom_data: std::sync::Mutex::new(custom_data),
            sky_light_height_cache: std::sync::atomic::AtomicU32::new(0),
            preserved_tags: std::sync::Mutex::new(preserved_tags),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        })
    }

    pub fn internal_to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.to_anvil_bytes(crate::biome::custom::name)
    }

    #[allow(clippy::too_many_lines)]
    fn to_anvil_bytes(
        &self,
        biome_name: impl Fn(u8) -> Option<Box<str>>,
    ) -> Result<Bytes, ChunkSerializingError> {
        use pumpkin_nbt::tag::NbtTag;

        fn extract_light_ref(light: Option<&LightContainer>) -> Option<&[u8]> {
            match light {
                Some(LightContainer::Full(data)) => Some(data.as_ref()),
                _ => None,
            }
        }

        let is_light_correct = self
            .light_populated
            .load(std::sync::atomic::Ordering::Relaxed);

        let block_entity_records_checked = self.section.block_entity_records_checked();
        let block_entities_nbt = {
            let entities_guard = self
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entities_guard.values().cloned().collect::<Vec<_>>()
        };

        let light_lock = self
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let heightmap_lock = self
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let block_lock = self
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let biome_lock = self
            .section
            .biome_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let min_section_y = (self.section.min_y >> 4) as i8;

        let mut root_compound = NbtCompound::new();

        // First, so that every tag this server does model overwrites whatever
        // the chunk arrived with. Going the other way round would let a stale
        // value survive any name missing from `MODELLED_ROOT_TAGS`, which is a
        // worse failure than the dropped tags this exists to prevent.
        {
            let preserved = self
                .preserved_tags
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (name, tag) in &preserved.child_tags {
                root_compound.put(name, tag.clone());
            }
        }

        crate::generation::entity::store(
            &mut root_compound,
            self.generation_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        );
        root_compound.put_int("DataVersion", WORLD_DATA_VERSION);
        root_compound.put_int("xPos", self.x);
        root_compound.put_int("zPos", self.z);
        root_compound.put_int("yPos", section_coords::block_to_section(self.section.min_y));

        let status_str = match self.status {
            ChunkStatus::Empty => "minecraft:empty",
            ChunkStatus::StructureStarts => "minecraft:structure_starts",
            ChunkStatus::StructureReferences => "minecraft:structure_references",
            ChunkStatus::NoiseBiomes => "minecraft:noise_biomes",
            ChunkStatus::Biomes => "minecraft:biomes",
            ChunkStatus::Terrain => "minecraft:terrain",
            ChunkStatus::Features => "minecraft:features",
            ChunkStatus::InitializeLight => "minecraft:initialize_light",
            ChunkStatus::Light => "minecraft:light",
            ChunkStatus::Spawn => "minecraft:spawn",
            ChunkStatus::Full => "minecraft:full",
        };
        root_compound.put_string("status", status_str.to_string());
        root_compound.put_string("Status", status_str.to_string());

        let mut heightmaps_compound = NbtCompound::new();
        if let Some(ref arr) = heightmap_lock.world_surface {
            heightmaps_compound.put("WORLD_SURFACE", NbtTag::LongArray(arr.to_vec()));
        }
        if let Some(ref arr) = heightmap_lock.motion_blocking {
            heightmaps_compound.put("MOTION_BLOCKING", NbtTag::LongArray(arr.to_vec()));
        }
        if let Some(ref arr) = heightmap_lock.motion_blocking_no_leaves {
            heightmaps_compound.put("MOTION_BLOCKING_NO_LEAVES", NbtTag::LongArray(arr.to_vec()));
        }
        root_compound.put_compound("Heightmaps", heightmaps_compound);

        let top_stored_sky = top_stored_sky_section(&light_lock.sky_light);

        let mut sections_list = Vec::new();
        for i in 0..self.section.count {
            let mut section_comp = NbtCompound::new();
            let y_val = i as i8 + min_section_y;
            section_comp.put_byte("Y", y_val);

            // block_states
            let block_states_nbt = block_lock[i].to_disk_nbt();
            let mut bs_comp = NbtCompound::new();
            if let Some(ref data_arr) = block_states_nbt.data {
                bs_comp.put("data", NbtTag::LongArray(data_arr.to_vec()));
            }
            let palette_tags: Vec<NbtTag> = block_states_nbt
                .palette
                .iter()
                .map(|&id| {
                    let block = Block::from_state_id(id);
                    let mut comp = NbtCompound::new();
                    let name = if block.name.starts_with("minecraft:") {
                        block.name.to_string()
                    } else {
                        format!("minecraft:{}", block.name)
                    };
                    comp.put_string("Name", name);
                    if !block.property_slots.is_empty() {
                        let mut props_comp = NbtCompound::new();
                        for p in block.property_values(id) {
                            props_comp.put_string(p.key_str(), p.value_str().to_string());
                        }
                        comp.put_compound("Properties", props_comp);
                    }
                    NbtTag::Compound(comp)
                })
                .collect();
            bs_comp.put_list("palette", palette_tags);
            section_comp.put_compound("block_states", bs_comp);

            // biomes
            let biomes_nbt = biome_lock[i].to_disk_nbt();
            let mut b_comp = NbtCompound::new();
            if let Some(ref data_arr) = biomes_nbt.data {
                b_comp.put("data", NbtTag::LongArray(data_arr.to_vec()));
            }
            let biome_palette_tags: Vec<NbtTag> = biomes_nbt
                .palette
                .iter()
                .map(|&val| {
                    if let Some(custom) = biome_name(val) {
                        return NbtTag::String(custom);
                    }
                    let name = pumpkin_data::biome::Biome::from_id(val)
                        .map_or("plains", |b| b.registry_id);
                    let full_name = if name.starts_with("minecraft:") {
                        name.to_string()
                    } else {
                        format!("minecraft:{name}")
                    };
                    NbtTag::String(full_name.into())
                })
                .collect();
            b_comp.put_list("palette", biome_palette_tags);
            section_comp.put_compound("biomes", b_comp);

            // block_light
            if let Some(light_data) = extract_light_ref(light_lock.block_light.get(i)) {
                let bytes: Box<[i8]> = light_data.iter().map(|&x| x as i8).collect();
                section_comp.put("BlockLight", NbtTag::ByteArray(bytes));
            }

            // sky_light, uniform sections included where the reader can't infer them
            match light_lock.sky_light.get(i) {
                Some(LightContainer::Full(data)) => {
                    let bytes: Box<[i8]> = data.iter().map(|&x| x as i8).collect();
                    section_comp.put("SkyLight", NbtTag::ByteArray(bytes));
                }
                Some(LightContainer::Empty(level))
                    if top_stored_sky.is_some_and(|top| i == top || (i < top && *level != 0)) =>
                {
                    let packed = (*level << 4 | *level) as i8;
                    let bytes: Box<[i8]> = vec![packed; LightContainer::ARRAY_SIZE].into();
                    section_comp.put("SkyLight", NbtTag::ByteArray(bytes));
                }
                _ => {}
            }

            sections_list.push(NbtTag::Compound(section_comp));
        }
        root_compound.put_list("sections", sections_list);

        let mut block_ticks_list = Vec::new();
        for tick in self.block_ticks.to_vec() {
            let mut tick_comp = NbtCompound::new();
            tick_comp.put_int("x", tick.position.0.x);
            tick_comp.put_int("y", tick.position.0.y);
            tick_comp.put_int("z", tick.position.0.z);
            tick_comp.put_int("t", tick.delay);
            tick_comp.put_int("p", tick.priority as i32);
            tick_comp.put_string("i", tick.value.to_resource_location());
            block_ticks_list.push(NbtTag::Compound(tick_comp));
        }
        root_compound.put_list("block_ticks", block_ticks_list);

        let mut fluid_ticks_list = Vec::new();
        for tick in self.fluid_ticks.to_vec() {
            let mut tick_comp = NbtCompound::new();
            tick_comp.put_int("x", tick.position.0.x);
            tick_comp.put_int("y", tick.position.0.y);
            tick_comp.put_int("z", tick.position.0.z);
            tick_comp.put_int("t", tick.delay);
            tick_comp.put_int("p", tick.priority as i32);
            tick_comp.put_string("i", tick.value.to_resource_location());
            fluid_ticks_list.push(NbtTag::Compound(tick_comp));
        }
        root_compound.put_list("fluid_ticks", fluid_ticks_list);

        let mut block_entities_list = Vec::new();
        for entity_comp in block_entities_nbt {
            block_entities_list.push(NbtTag::Compound(entity_comp));
        }
        root_compound.put_list("block_entities", block_entities_list);
        if block_entity_records_checked {
            root_compound.put_bool(BLOCK_ENTITY_RECORDS_CHECKED_TAG, true);
        }

        root_compound.put_bool("isLightOn", is_light_correct);
        root_compound.put_long(
            "InhabitedTime",
            self.inhabited_time.load(Ordering::Relaxed) as i64,
        );

        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Same lock as the copy below, so a late quadrant flag can't slip in between.
        crate::lighting::SkyLightHeightMigration::persist_locked(self, &mut custom_data);
        if !custom_data.is_empty() {
            root_compound.put_compound("PumpkinCustomData", custom_data.clone());
        }

        let nbt = pumpkin_nbt::Nbt::from(root_compound);
        nbt.try_write().map_err(Into::into)
    }

    pub fn internal_to_pump_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.to_pump_bytes_with_custom_biomes(crate::biome::custom::name)
    }

    #[allow(clippy::too_many_lines)]
    fn to_pump_bytes_with_custom_biomes(
        &self,
        custom_biome_name: impl Fn(u8) -> Option<Box<str>>,
    ) -> Result<Bytes, ChunkSerializingError> {
        let is_light_correct = self.light_populated.load(Ordering::Relaxed);
        let block_entity_records_checked = self.section.block_entity_records_checked();
        let block_entities_nbt = {
            let entities_guard = self
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Conversion precedes activation. Restrict unique keys to the stored volume
            // so stale records cannot push a chunk over the Pump reader's limit.
            entities_guard
                .iter()
                .filter(|(pos, _)| self.contains_block_position(**pos))
                .map(|(_, nbt)| nbt.clone())
                .collect::<Vec<_>>()
        };

        let light_lock = self
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let heightmap_lock = self
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let block_lock = self
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let biome_lock = self
            .section
            .biome_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::lighting::SkyLightHeightMigration::persist_locked(self, &mut custom_data);
        let mut preserved_tags = self
            .preserved_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        crate::generation::entity::store(
            &mut preserved_tags,
            self.generation_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        );

        let ws = heightmap_lock
            .world_surface
            .as_deref()
            .filter(|a| a.len() == ChunkHeightmaps::LONGS);
        let mb = heightmap_lock
            .motion_blocking
            .as_deref()
            .filter(|a| a.len() == ChunkHeightmaps::LONGS);
        let mbnl = heightmap_lock
            .motion_blocking_no_leaves
            .as_deref()
            .filter(|a| a.len() == ChunkHeightmaps::LONGS);
        let has_custom = !custom_data.is_empty();
        let has_preserved = !preserved_tags.is_empty();

        let mut flags = u8::from(is_light_correct);
        // Older v4 readers regenerate a chunk on count overflow. Make them refuse
        // dense chunks as unsupported before reaching that check.
        let mut data_version = WORLD_DATA_VERSION;
        if block_entities_nbt.len() > LEGACY_BLOCK_ENTITY_LIMIT {
            flags |= DENSE_BLOCK_ENTITIES;
            data_version |= i32::MIN;
        }
        if has_custom {
            flags |= 1 << 4;
        }
        // Unmodeled Anvil root tags, so Anvil -> Pump -> Anvil keeps them.
        if has_preserved {
            flags |= 1 << 5;
        }
        if block_entity_records_checked {
            flags |= BLOCK_ENTITY_RECORDS_CHECKED;
        }

        let status_u8 = match self.status {
            ChunkStatus::Empty => 0,
            ChunkStatus::StructureStarts => 1,
            ChunkStatus::StructureReferences => 2,
            ChunkStatus::Biomes => 3,
            ChunkStatus::Terrain => 4,
            ChunkStatus::Features => 5,
            ChunkStatus::InitializeLight => 6,
            ChunkStatus::Light => 7,
            ChunkStatus::Spawn => 8,
            ChunkStatus::Full => 9,
            // Appended so existing files keep their ids.
            ChunkStatus::NoiseBiomes => 10,
        };

        let block_ticks = self.block_ticks.to_vec();
        let fluid_ticks = self.fluid_ticks.to_vec();

        let mut block_state_table = Vec::new();
        let mut block_state_index = FxHashMap::default();
        let mut biome_table = Vec::new();
        let mut biome_index = FxHashMap::default();
        for i in 0..self.section.count {
            block_lock[i].collect_pump_v4_states(&mut block_state_table, &mut block_state_index);
            biome_lock[i].collect_pump_v4_biomes(&mut biome_table, &mut biome_index);
        }

        let mut block_tick_table: Vec<&'static Block> = Vec::new();
        let mut block_tick_index: FxHashMap<BlockId, u16> = FxHashMap::default();
        for tick in &block_ticks {
            if !block_tick_index.contains_key(&tick.value.id)
                && let Ok(idx) = u16::try_from(block_tick_table.len())
            {
                block_tick_index.insert(tick.value.id, idx);
                block_tick_table.push(tick.value);
            }
        }

        let mut fluid_tick_table: Vec<&'static Fluid> = Vec::new();
        let mut fluid_tick_index: FxHashMap<u16, u16> = FxHashMap::default();
        for tick in &fluid_ticks {
            if !fluid_tick_index.contains_key(&tick.value.id)
                && let Ok(idx) = u16::try_from(fluid_tick_table.len())
            {
                fluid_tick_index.insert(tick.value.id, idx);
                fluid_tick_table.push(tick.value);
            }
        }

        let mut out = Vec::with_capacity(16 * 1024);
        out.extend_from_slice(&pump::PUMP_CHUNK_MAGIC);
        out.put_u8(PUMP_CHUNK_VERSION);
        out.put_i32(data_version);
        out.put_i32(self.x);
        out.put_i32(self.z);
        out.put_i32(self.section.min_y);
        out.put_u8(status_u8);
        out.put_u8(flags);
        out.put_u64(self.inhabited_time.load(Ordering::Relaxed));

        let heightmaps = [
            (PUMP_HEIGHTMAP_WORLD_SURFACE, ws),
            (PUMP_HEIGHTMAP_MOTION_BLOCKING, mb),
            (PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES, mbnl),
        ];
        let heightmap_count = heightmaps.iter().filter(|(_, hm)| hm.is_some()).count() as u8;
        out.put_u8(heightmap_count);
        for (kind, hm) in heightmaps {
            if let Some(arr) = hm {
                out.put_u8(kind);
                out.put_u16(arr.len() as u16);
                for &val in arr {
                    out.put_i64(val);
                }
            }
        }

        out.put_u16(block_state_table.len() as u16);
        for state_id in block_state_table {
            let block = Block::from_state_id(state_id);
            write_pump_resource_location(&mut out, block.name);
            out.put_u8(block.property_slots.len() as u8);
            for prop in block.property_values(state_id) {
                write_pump_str(&mut out, prop.key_str());
                write_pump_str(&mut out, prop.value_str());
            }
        }

        out.put_u16(biome_table.len() as u16);
        for biome_id in biome_table {
            if let Some(biome) = Biome::from_id(biome_id) {
                write_pump_resource_location(&mut out, biome.registry_id);
            } else if let Some(name) = custom_biome_name(biome_id) {
                if name.len() > PUMP_MAX_STRING_BYTES {
                    return Err(ChunkSerializingError::BiomeNameTooLong(biome_id));
                }
                write_pump_str(&mut out, &name);
            } else {
                write_pump_resource_location(&mut out, "plains");
            }
        }

        out.put_u16(block_tick_table.len() as u16);
        for block in block_tick_table {
            write_pump_resource_location(&mut out, block.name);
        }

        out.put_u16(fluid_tick_table.len() as u16);
        for fluid in fluid_tick_table {
            write_pump_resource_location(&mut out, fluid.name);
        }

        out.put_u16(self.section.count as u16);
        for i in 0..self.section.count {
            block_lock[i].write_pump_binary_v4(&mut out, &block_state_index);
            biome_lock[i].write_pump_binary_v4(&mut out, &biome_index);

            let bl = pump_light_payload(light_lock.block_light.get(i));
            let sl = pump_light_payload(light_lock.sky_light.get(i));
            let mut light_flags = 0u8;
            for (payload, full_flag, uniform_flag) in [
                (&bl, PUMP_BLOCK_LIGHT_FULL, PUMP_BLOCK_LIGHT_UNIFORM),
                (&sl, PUMP_SKY_LIGHT_FULL, PUMP_SKY_LIGHT_UNIFORM),
            ] {
                match payload {
                    PumpLight::Full(_) => light_flags |= full_flag,
                    PumpLight::Uniform(_) => light_flags |= uniform_flag,
                    PumpLight::Dark => {}
                }
            }
            out.put_u8(light_flags);
            for payload in [bl, sl] {
                match payload {
                    PumpLight::Full(data) => out.extend_from_slice(data),
                    PumpLight::Uniform(level) => out.put_u8(level),
                    PumpLight::Dark => {}
                }
            }
        }

        out.put_u32(block_ticks.len() as u32);
        for tick in block_ticks {
            out.put_i32(tick.position.0.x);
            out.put_i32(tick.position.0.y);
            out.put_i32(tick.position.0.z);
            out.put_i32(tick.delay);
            out.put_i8(tick.priority as i32 as i8);
            out.put_u16(block_tick_index.get(&tick.value.id).copied().unwrap_or(0));
        }

        out.put_u32(fluid_ticks.len() as u32);
        for tick in fluid_ticks {
            out.put_i32(tick.position.0.x);
            out.put_i32(tick.position.0.y);
            out.put_i32(tick.position.0.z);
            out.put_i32(tick.delay);
            out.put_i8(tick.priority as i32 as i8);
            out.put_u16(fluid_tick_index.get(&tick.value.id).copied().unwrap_or(0));
        }

        out.put_u32(block_entities_nbt.len() as u32);
        for compound in block_entities_nbt
            .into_iter()
            .chain(has_custom.then(|| custom_data.clone()))
            .chain(has_preserved.then(|| preserved_tags.clone()))
        {
            let bytes = pumpkin_nbt::Nbt::from(compound).try_write_unnamed()?;
            out.put_u32(bytes.len() as u32);
            out.extend_from_slice(&bytes);
        }

        Ok(out.into())
    }

    pub fn internal_from_pump_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Self, ChunkParsingError> {
        Self::decode_pump(chunk_data, position, |_, name| {
            crate::biome::custom::id(name)
        })
    }

    /// Conversion runs before plugins register biomes. Keep the IDs local to this chunk.
    pub(crate) fn pump_to_anvil_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Bytes, ChunkConversionError> {
        let mut names = std::collections::HashMap::new();
        let chunk = Self::decode_pump(chunk_data, position, |id, name| {
            names.insert(id, Box::<str>::from(name));
            Some(id)
        })
        .map_err(ChunkReadingError::ParsingError)?;
        chunk
            .to_anvil_bytes(|id| names.get(&id).cloned())
            .map_err(Into::into)
    }

    /// Upgrades a legacy `PCHK` v1/v2/v3 payload to v4 while preserving custom biome names
    /// before plugins register them.
    pub(crate) fn upgrade_pump_chunk_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Bytes, ChunkConversionError> {
        let mut names = std::collections::HashMap::new();
        let chunk = Self::decode_pump(chunk_data, position, |id, name| {
            names.insert(id, Box::<str>::from(name));
            Some(id)
        })
        .map_err(ChunkReadingError::ParsingError)?;
        chunk
            .to_pump_bytes_with_custom_biomes(|id| names.get(&id).cloned())
            .map_err(Into::into)
    }

    #[allow(clippy::too_many_lines)]
    fn decode_pump(
        chunk_data: &[u8],
        position: Vector2<i32>,
        mut resolve: impl FnMut(u8, &str) -> Option<u8>,
    ) -> Result<Self, ChunkParsingError> {
        const HEADER_MIN_LEN: usize = 4 + 1 + 4 + 4 + 4 + 4 + 1 + 1 + 8;
        const MAX_SECTIONS: usize = 256;

        if chunk_data.len() < HEADER_MIN_LEN || chunk_data[..4] != pump::PUMP_CHUNK_MAGIC {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid pump chunk header".into(),
            ));
        }

        let mut buf = &chunk_data[4..];
        let version = buf.get_u8();
        if version > PUMP_CHUNK_VERSION {
            return Err(ChunkParsingError::UnsupportedPumpVersion(version));
        }
        if version == 0 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid pump chunk version 0".into(),
            ));
        }
        let is_v4 = version >= PUMP_CHUNK_VERSION;

        let stored_version = buf.get_i32();
        let dense = is_v4 && stored_version < 0;
        let data_version = if dense {
            stored_version & i32::MAX
        } else {
            stored_version
        };
        check_chunk_data_version(data_version)?;
        if !is_v4 && data_version < WORLD_DATA_VERSION {
            // Legacy PCHK v1/v2/v3 payloads store raw numeric IDs tied to a single DataVersion.
            return Err(ChunkParsingError::UnsupportedDataVersion(data_version));
        }
        let x_pos = buf.get_i32();
        let z_pos = buf.get_i32();
        if x_pos != position.x || z_pos != position.y {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Expected data for chunk {},{} but got it for {},{}!",
                position.x, position.y, x_pos, z_pos,
            )));
        }

        let min_y = buf.get_i32();
        let status_u8 = buf.get_u8();
        let flags = buf.get_u8();
        if dense != (flags & DENSE_BLOCK_ENTITIES != 0) {
            return Err(ChunkParsingError::UnsupportedDataVersion(stored_version));
        }
        let inhabited_time = buf.get_u64();

        let status = match status_u8 {
            1 => ChunkStatus::StructureStarts,
            2 => ChunkStatus::StructureReferences,
            3 => ChunkStatus::Biomes,
            10 => ChunkStatus::NoiseBiomes,
            4 => ChunkStatus::Terrain,
            5 => ChunkStatus::Features,
            6 => ChunkStatus::InitializeLight,
            7 => ChunkStatus::Light,
            8 => ChunkStatus::Spawn,
            9 => ChunkStatus::Full,
            _ => ChunkStatus::Empty,
        };
        let light_correct = (flags & 1) != 0;

        let heightmaps = if is_v4 {
            if !buf.has_remaining() {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading heightmap count".into(),
                ));
            }
            let count = buf.get_u8() as usize;
            if count > PUMP_MAX_HEIGHTMAPS {
                return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                    "Heightmap count {count} exceeds maximum {PUMP_MAX_HEIGHTMAPS}"
                )));
            }
            let mut world_surface = None;
            let mut motion_blocking = None;
            let mut motion_blocking_no_leaves = None;
            for _ in 0..count {
                if buf.remaining() < 3 {
                    return Err(ChunkParsingError::ErrorDeserializingChunk(
                        "Unexpected EOF reading heightmap header".into(),
                    ));
                }
                let kind = buf.get_u8();
                let long_count = buf.get_u16() as usize;
                if long_count > PUMP_MAX_HEIGHTMAP_LONGS || buf.remaining() < long_count * 8 {
                    return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                        "Invalid heightmap long count {long_count}"
                    )));
                }
                if long_count == ChunkHeightmaps::LONGS
                    && matches!(
                        kind,
                        PUMP_HEIGHTMAP_WORLD_SURFACE
                            | PUMP_HEIGHTMAP_MOTION_BLOCKING
                            | PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES
                    )
                {
                    let mut hm = Vec::with_capacity(long_count);
                    for _ in 0..long_count {
                        hm.push(buf.get_i64());
                    }
                    let boxed = hm.into_boxed_slice();
                    match kind {
                        PUMP_HEIGHTMAP_WORLD_SURFACE => world_surface = Some(boxed),
                        PUMP_HEIGHTMAP_MOTION_BLOCKING => motion_blocking = Some(boxed),
                        PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES => {
                            motion_blocking_no_leaves = Some(boxed);
                        }
                        _ => {}
                    }
                } else {
                    buf.advance(long_count * 8);
                }
            }
            ChunkHeightmaps {
                world_surface,
                motion_blocking,
                motion_blocking_no_leaves,
            }
        } else {
            let read_heightmap =
                |buf: &mut &[u8], present: bool| -> Result<Option<Box<[i64]>>, ChunkParsingError> {
                    if !present {
                        return Ok(None);
                    }
                    if buf.remaining() < ChunkHeightmaps::LONGS * 8 {
                        return Err(ChunkParsingError::ErrorDeserializingChunk(
                            "Unexpected EOF reading heightmap".into(),
                        ));
                    }
                    let mut hm = Vec::with_capacity(ChunkHeightmaps::LONGS);
                    for _ in 0..ChunkHeightmaps::LONGS {
                        hm.push(buf.get_i64());
                    }
                    Ok(Some(hm.into_boxed_slice()))
                };

            ChunkHeightmaps {
                world_surface: read_heightmap(&mut buf, (flags & (1 << 1)) != 0)?,
                motion_blocking: read_heightmap(&mut buf, (flags & (1 << 2)) != 0)?,
                motion_blocking_no_leaves: read_heightmap(&mut buf, (flags & (1 << 3)) != 0)?,
            }
        };

        let (v4_tables, biome_ids) = if is_v4 {
            (
                Some((
                    read_pump_v4_block_state_table(&mut buf)?,
                    read_pump_v4_biome_table(&mut buf, &mut resolve)?,
                    read_pump_v4_block_table(&mut buf)?,
                    read_pump_v4_fluid_table(&mut buf)?,
                )),
                None,
            )
        } else {
            let biome_ids = (version == PUMP_CHUNK_VERSION_NAMED_BIOMES)
                .then(|| read_pump_biome_names(&mut buf, &mut resolve))
                .transpose()?;
            (None, biome_ids)
        };

        if buf.remaining() < 2 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading section count".into(),
            ));
        }
        let section_count = buf.get_u16() as usize;
        if section_count > MAX_SECTIONS {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Section count {section_count} exceeds maximum {MAX_SECTIONS}"
            )));
        }

        let mut block_palettes = Vec::with_capacity(section_count);
        let mut biome_palettes = Vec::with_capacity(section_count);
        let mut block_lights = Vec::with_capacity(section_count);
        let mut sky_lights = Vec::with_capacity(section_count);

        for _ in 0..section_count {
            if let Some((ref block_state_table, ref biome_table, _, _)) = v4_tables {
                block_palettes.push(BlockPalette::read_pump_binary_v4(
                    &mut buf,
                    block_state_table,
                )?);
                biome_palettes.push(BiomePalette::read_pump_binary_v4(&mut buf, biome_table)?);
            } else {
                block_palettes.push(BlockPalette::read_pump_binary(&mut buf)?);
                biome_palettes.push(BiomePalette::read_pump_binary(
                    &mut buf,
                    biome_ids.as_ref(),
                )?);
            }

            if !buf.has_remaining() {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading section light flags".into(),
                ));
            }
            let light_flags = buf.get_u8();
            // v1 is read the same way: older writers never set the uniform flags, and v1
            // files from before the bump that did set them mean the same thing.
            let block_light = read_pump_light(
                &mut buf,
                light_flags,
                PUMP_BLOCK_LIGHT_FULL,
                PUMP_BLOCK_LIGHT_UNIFORM,
                "block light",
            )?;
            let sky_light = read_pump_light(
                &mut buf,
                light_flags,
                PUMP_SKY_LIGHT_FULL,
                PUMP_SKY_LIGHT_UNIFORM,
                "sky light",
            )?;
            block_lights.push(block_light);
            sky_lights.push(sky_light);
        }

        let (random_tick_sections, randomly_ticking_mask) =
            ChunkSections::build_random_tick_sections_cache(&block_palettes);
        let section = ChunkSections {
            count: block_palettes.len(),
            block_sections: RwLock::new(block_palettes.into_boxed_slice()),
            random_tick_sections: RwLock::new(random_tick_sections),
            randomly_ticking_mask: crate::chunk::RandomTickMask::from_bits(randomly_ticking_mask),
            biome_sections: RwLock::new(biome_palettes.into_boxed_slice()),
            min_y,
            block_entity_records_checked: AtomicBool::new(
                flags & BLOCK_ENTITY_RECORDS_CHECKED != 0,
            ),
        };
        let light_engine = ChunkLight {
            block_light: block_lights.into_boxed_slice(),
            sky_light: sky_lights.into_boxed_slice(),
        };

        let tick_record_bytes = if is_v4 { 19 } else { 16 };
        if buf.remaining() < 4 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading block tick count".into(),
            ));
        }
        let block_tick_count = buf.get_u32() as usize;
        // No count limit, like vanilla: the writer has none, and the remaining bytes bound the
        // allocation.
        if buf.remaining() < block_tick_count * tick_record_bytes {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid block tick count".into(),
            ));
        }
        let mut block_ticks = Vec::with_capacity(block_tick_count);
        for _ in 0..block_tick_count {
            let x = buf.get_i32();
            let y = buf.get_i32();
            let z = buf.get_i32();
            // v4 keeps vanilla's signed `t`, negative when overdue.
            let delay = if is_v4 {
                buf.get_i32()
            } else {
                i32::from(buf.get_u8())
            };
            let priority = i32::from(buf.get_i8());
            let raw_id = buf.get_u16();
            let block = if let Some((_, _, ref block_table, _)) = v4_tables {
                *block_table.get(raw_id as usize).ok_or_else(|| {
                    ChunkParsingError::ErrorDeserializingChunk(format!(
                        "Block tick target index {raw_id} out of bounds (len {})",
                        block_table.len()
                    ))
                })?
            } else {
                BlockId::new(raw_id).map(Block::from_id)
            };
            if let Ok(priority) = TickPriority::try_from(priority)
                && let Some(value) = block
            {
                block_ticks.push(ScheduledTick {
                    delay,
                    priority,
                    position: BlockPos::new(x, y, z),
                    value,
                });
            }
        }

        if buf.remaining() < 4 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading fluid tick count".into(),
            ));
        }
        let fluid_tick_count = buf.get_u32() as usize;
        if buf.remaining() < fluid_tick_count * tick_record_bytes {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid fluid tick count".into(),
            ));
        }
        let mut fluid_ticks = Vec::with_capacity(fluid_tick_count);
        for _ in 0..fluid_tick_count {
            let x = buf.get_i32();
            let y = buf.get_i32();
            let z = buf.get_i32();
            // v4 keeps vanilla's signed `t`, negative when overdue.
            let delay = if is_v4 {
                buf.get_i32()
            } else {
                i32::from(buf.get_u8())
            };
            let priority = i32::from(buf.get_i8());
            let raw_id = buf.get_u16();
            let fluid = if let Some((_, _, _, ref fluid_table)) = v4_tables {
                *fluid_table.get(raw_id as usize).ok_or_else(|| {
                    ChunkParsingError::ErrorDeserializingChunk(format!(
                        "Fluid tick target index {raw_id} out of bounds (len {})",
                        fluid_table.len()
                    ))
                })?
            } else {
                Fluid::from_id(raw_id)
            };
            if let Ok(priority) = TickPriority::try_from(priority)
                && let Some(value) = fluid
            {
                fluid_ticks.push(ScheduledTick {
                    delay,
                    priority,
                    position: BlockPos::new(x, y, z),
                    value,
                });
            }
        }

        if buf.remaining() < 4 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading block entity count".into(),
            ));
        }
        let be_count = buf.get_u32() as usize;
        if dense && be_count <= LEGACY_BLOCK_ENTITY_LIMIT {
            return Err(ChunkParsingError::UnsupportedDataVersion(stored_version));
        }
        let be_limit = pump_block_entity_limit(section_count);
        if be_count > be_limit {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Block entity count {be_count} exceeds maximum {be_limit}"
            )));
        }
        let mut block_entities = FxHashMap::default();
        for _ in 0..be_count {
            if buf.remaining() < 4 {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading block entity length".into(),
                ));
            }
            let len = buf.get_u32() as usize;
            if buf.remaining() < len {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading block entity payload".into(),
                ));
            }
            let mut cursor = std::io::Cursor::new(&buf[..len]);
            let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
            let mut nbt = pumpkin_nbt::Nbt::read_unnamed(&mut reader)
                .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?
                .root_tag;
            buf.advance(len);
            if data_version < WORLD_DATA_VERSION {
                pumpkin_datafix::update_to_current(
                    pumpkin_datafix::DataFixType::BlockEntity,
                    &mut nbt,
                    data_version,
                    &pumpkin_datafix::FixContext::default(),
                );
            }
            if let Some(x) = nbt.get_int("x")
                && let Some(y) = nbt.get_int("y")
                && let Some(z) = nbt.get_int("z")
            {
                block_entities.insert(BlockPos::new(x, y, z), nbt);
            }
        }

        let read_nbt = |buf: &mut &[u8], what: &str| -> Result<NbtCompound, ChunkParsingError> {
            if buf.remaining() < 4 {
                return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                    "Unexpected EOF reading {what} length"
                )));
            }
            let len = buf.get_u32() as usize;
            if buf.remaining() < len {
                return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                    "Unexpected EOF reading {what} payload"
                )));
            }
            let mut cursor = std::io::Cursor::new(&buf[..len]);
            let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
            let mut nbt = pumpkin_nbt::Nbt::read_unnamed(&mut reader)
                .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?
                .root_tag;
            buf.advance(len);
            if data_version < WORLD_DATA_VERSION {
                pumpkin_datafix::update_to_current(
                    pumpkin_datafix::DataFixType::BlockEntity,
                    &mut nbt,
                    data_version,
                    &pumpkin_datafix::FixContext::default(),
                );
            }
            Ok(nbt)
        };

        let custom_data = if (flags & (1 << 4)) != 0 {
            read_nbt(&mut buf, "custom data")?
        } else {
            NbtCompound::default()
        };
        let mut preserved_tags = if (flags & (1 << 5)) != 0 {
            read_nbt(&mut buf, "preserved tags")?
        } else {
            NbtCompound::default()
        };
        let generation_entities = crate::generation::entity::take(&mut preserved_tags);

        let status = if status == ChunkStatus::Empty {
            parse_nbt_to_chunk_status(&preserved_tags)
        } else {
            status
        };

        Ok(Self {
            section,
            heightmap: std::sync::Mutex::new(heightmaps),
            x: position.x,
            z: position.y,
            // Mark legacy PCHK v1/v2/v3 or upgraded chunks dirty so they save as current v4.
            dirty: AtomicBool::new(!is_v4 || data_version < WORLD_DATA_VERSION),
            block_ticks: chunk_ticks(block_ticks, position),
            fluid_ticks: chunk_ticks(fluid_ticks, position),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: std::sync::Mutex::new(block_entities),
            generation_entities: std::sync::Arc::new(std::sync::Mutex::new(generation_entities)),
            light_engine: std::sync::Mutex::new(light_engine),
            light_populated: AtomicBool::new(light_correct),
            status,
            blending_data: None,
            inhabited_time: AtomicU64::new(inhabited_time),
            custom_data: std::sync::Mutex::new(custom_data),
            sky_light_height_cache: std::sync::atomic::AtomicU32::new(0),
            preserved_tags: std::sync::Mutex::new(preserved_tags),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        })
    }

    pub fn set_custom_data(&self, namespace: &str, key: &str, value: pumpkin_nbt::tag::NbtTag) {
        self.write_custom_data(namespace, key, value);
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Stores custom data **without** marking the chunk dirty.
    ///
    /// Only for values that are purely derived from the chunk and can be recomputed for
    /// free if they are lost — a cache written back, not user state. Marking the chunk
    /// dirty here would force a full rewrite of every chunk merely because something read
    /// it, which is exactly the load-time overhead such caches exist to avoid. The value
    /// still rides along whenever the chunk is saved for some other reason.
    pub fn set_derived_custom_data(
        &self,
        namespace: &str,
        key: &str,
        value: pumpkin_nbt::tag::NbtTag,
    ) {
        self.write_custom_data(namespace, key, value);
    }

    fn write_custom_data(&self, namespace: &str, key: &str, value: pumpkin_nbt::tag::NbtTag) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut namespace_data = custom_data
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                pumpkin_nbt::tag::NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        custom_data.child_tags.insert(
            namespace.into(),
            pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
        );
    }

    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<pumpkin_nbt::tag::NbtTag> {
        let custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        custom_data
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_custom_data(&self, namespace: &str, key: &str) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let Some(pumpkin_nbt::tag::NbtTag::Compound(mut namespace_data)) =
            custom_data.child_tags.remove(namespace)
        else {
            return;
        };

        namespace_data.child_tags.remove(key);
        if !namespace_data.is_empty() {
            custom_data.child_tags.insert(
                namespace.into(),
                pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
            );
        }
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.get_custom_data(namespace, key).is_some()
    }
}

impl PathFromLevelFolder for ChunkEntityData {
    #[inline]
    fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf {
        folder.entities_folder.join(file_name)
    }
}

impl Dirtiable for ChunkEntityData {
    #[inline]
    fn mark_dirty(&self, flag: bool) {
        self.dirty.store(flag, Ordering::Relaxed);
    }

    #[inline]
    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }
}

impl SingleChunkDataSerializer for ChunkEntityData {
    #[inline]
    fn from_bytes(bytes: &Bytes, pos: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        Self::internal_from_bytes(bytes, pos).map_err(ChunkReadingError::ParsingError)
    }

    #[inline]
    fn to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.internal_to_bytes()
    }

    #[inline]
    fn position(&self) -> (i32, i32) {
        (self.x, self.z)
    }
}

impl ChunkEntityData {
    fn internal_from_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Self, ChunkParsingError> {
        let is_named = chunk_data.len() >= 3
            && chunk_data[0] == 0x0a
            && chunk_data[1] == 0x00
            && chunk_data[2] == 0x00;
        let mut cursor = std::io::Cursor::new(chunk_data);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        let nbt = if is_named {
            pumpkin_nbt::Nbt::read(&mut reader)
        } else {
            pumpkin_nbt::Nbt::read_unnamed(&mut reader)
        }
        .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?;

        let mut root_tag = nbt.root_tag;
        let data_version = root_tag.get_int("DataVersion").ok_or_else(|| {
            ChunkParsingError::ErrorDeserializingChunk("Missing DataVersion".to_string())
        })?;
        check_chunk_data_version(data_version)?;
        let upgraded = data_version < WORLD_DATA_VERSION
            && pumpkin_datafix::update_to_current(
                pumpkin_datafix::DataFixType::EntityChunk,
                &mut root_tag,
                data_version,
                &pumpkin_datafix::FixContext::default(),
            );

        let pos_array = match (
            root_tag.get_int("Position-X"),
            root_tag.get_int("Position-Z"),
        ) {
            (Some(x), Some(z)) => [x, z],
            _ => {
                if let Some(pumpkin_nbt::tag::NbtTag::IntArray(pos)) = root_tag.get("Position") {
                    if pos.len() >= 2 {
                        [pos[0], pos[1]]
                    } else {
                        [0, 0]
                    }
                } else {
                    [0, 0]
                }
            }
        };

        if pos_array[0] != position.x || pos_array[1] != position.y {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Expected data for entity chunk {},{} but got it for {},{}!",
                position.x, position.y, pos_array[0], pos_array[1],
            )));
        }

        let entities = match root_tag.get("Entities") {
            Some(pumpkin_nbt::tag::NbtTag::List(list)) => list
                .iter()
                .filter_map(|t| match t {
                    pumpkin_nbt::tag::NbtTag::Compound(c) => Some(c.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };

        Ok(Self {
            x: position.x,
            z: position.y,
            data: std::sync::Mutex::new(entities),
            live: AtomicBool::new(false),
            activation_lock: std::sync::Arc::default(),
            activation_revision: std::sync::atomic::AtomicU64::new(0),
            generation_pending_sync: AtomicBool::new(false),
            applied_generation: std::sync::atomic::AtomicU64::new(
                root_tag
                    .get_long("PumpkinAppliedGeneration")
                    .unwrap_or_default() as u64,
            ),
            dirty: AtomicBool::new(upgraded),
        })
    }

    fn internal_to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", WORLD_DATA_VERSION);
        root.put(
            "Position",
            pumpkin_nbt::tag::NbtTag::IntArray(vec![self.x, self.z]),
        );
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let batch = self
            .applied_generation
            .load(std::sync::atomic::Ordering::Acquire);
        if batch != 0 {
            root.put_long("PumpkinAppliedGeneration", batch as i64);
        }
        let entities_tag: Vec<_> = data
            .iter()
            .map(|c| pumpkin_nbt::tag::NbtTag::Compound(c.clone()))
            .collect();
        drop(data);
        root.put_list("Entities", entities_tag);

        let nbt = pumpkin_nbt::Nbt::from(root);
        nbt.try_write().map_err(Into::into)
    }
}

#[derive(Clone)]
pub struct ChunkSectionBiomes {
    pub(crate) data: Option<Box<[i64]>>,
    pub(crate) palette: Box<[u8]>,
}

#[derive(Clone)]
pub struct ChunkSectionBlockStates {
    pub(crate) data: Option<Box<[i64]>>,
    pub(crate) palette: Box<[BlockStateId]>,
}

#[derive(Debug, Clone)]
pub enum LightContainer {
    Empty(u8),
    Full(Box<[u8]>),
}

impl LightContainer {
    pub const DIM: usize = 16;
    pub const ARRAY_SIZE: usize = Self::DIM * Self::DIM * Self::DIM / 2;

    #[must_use]
    pub fn new_empty(default: u8) -> Self {
        assert!(default <= 15, "Default value must be between 0 and 15");
        Self::Empty(default)
    }

    #[must_use]
    pub fn new(data: Box<[u8]>) -> Self {
        assert!(
            data.len() == Self::ARRAY_SIZE,
            "Data length must be {}",
            Self::ARRAY_SIZE
        );
        Self::Full(data)
    }

    #[must_use]
    pub fn new_filled(default: u8) -> Self {
        assert!(default <= 15, "Default value must be between 0 and 15");
        let value = default << 4 | default;
        Self::Full([value; Self::ARRAY_SIZE].into())
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        matches!(self, Self::Empty(_))
    }

    /// The one level every cell holds, or `None` once the section carries a real array
    #[must_use]
    pub const fn uniform_level(&self) -> Option<u8> {
        match self {
            Self::Empty(level) => Some(*level),
            Self::Full(_) => None,
        }
    }

    #[inline]
    const fn index(x: usize, y: usize, z: usize) -> usize {
        y * 16 * 16 + z * 16 + x
    }

    #[inline]
    #[must_use]
    pub fn get(&self, x: usize, y: usize, z: usize) -> u8 {
        match self {
            Self::Full(data) => {
                let index = Self::index(x, y, z);
                (data[index >> 1] >> (4 * (index & 1))) & 0x0F
            }
            Self::Empty(default) => *default,
        }
    }

    #[inline]
    pub fn set(&mut self, x: usize, y: usize, z: usize, value: u8) {
        match self {
            Self::Full(data) => {
                let index = Self::index(x, y, z);
                let shift = 4 * (index & 1);
                let mask = 0x0F << shift;
                data[index >> 1] = (data[index >> 1] & !mask) | (value << shift);
            }
            Self::Empty(default) => {
                if value != *default {
                    *self = Self::new_filled(*default);
                    self.set(x, y, z, value);
                }
            }
        }
    }

    #[inline]
    pub fn set_column_y_range(
        &mut self,
        x: usize,
        z: usize,
        y_start: usize,
        y_end: usize,
        value: u8,
    ) {
        if y_start >= y_end {
            return;
        }
        match self {
            Self::Full(data) => {
                let shift = 4 * (x & 1);
                let mask = 0x0F << shift;
                let val = (value & 0x0F) << shift;
                let mut byte_idx = (y_start * 256 + z * 16 + x) >> 1;
                for _ in y_start..y_end {
                    data[byte_idx] = (data[byte_idx] & !mask) | val;
                    byte_idx += 128;
                }
            }
            Self::Empty(default) => {
                if value != *default {
                    *self = Self::new_filled(*default);
                    self.set_column_y_range(x, z, y_start, y_end, value);
                }
            }
        }
    }

    #[inline]
    pub fn fill(&mut self, value: u8) {
        *self = Self::new_filled(value);
    }
}

impl Default for LightContainer {
    fn default() -> Self {
        Self::new_empty(15)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Block;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_nbt::tag::NbtTag;

    fn test_section(y: i32, block: &str, with_biomes: bool) -> NbtCompound {
        let mut block_states = NbtCompound::new();
        let mut air = NbtCompound::new();
        air.put_string("Name", "minecraft:air".to_string());
        let mut solid = NbtCompound::new();
        solid.put_string("Name", block.to_string());
        block_states.put(
            "palette",
            NbtTag::List(vec![NbtTag::Compound(air), NbtTag::Compound(solid)]),
        );
        block_states.put("data", NbtTag::LongArray(vec![1; 256]));

        let mut section = NbtCompound::new();
        section.put_int("Y", y);
        section.put("block_states", NbtTag::Compound(block_states));
        if with_biomes {
            let mut biomes = NbtCompound::new();
            biomes.put(
                "palette",
                NbtTag::List(vec![NbtTag::String("minecraft:plains".into())]),
            );
            section.put("biomes", NbtTag::Compound(biomes));
        }
        section
    }

    fn test_chunk(sections: Vec<NbtCompound>) -> pumpkin_nbt::Nbt {
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", WORLD_DATA_VERSION);
        root.put_int("xPos", 0);
        root.put_int("zPos", 0);
        root.put_string("Status", "minecraft:full".to_string());
        root.put(
            "sections",
            NbtTag::List(sections.into_iter().map(NbtTag::Compound).collect()),
        );
        pumpkin_nbt::Nbt::new(String::new(), root)
    }

    fn saved_root_tag(bytes: &Bytes) -> NbtCompound {
        let mut cursor = std::io::Cursor::new(bytes.as_ref());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        pumpkin_nbt::Nbt::read(&mut reader)
            .expect("saved chunk parses")
            .root_tag
    }
    fn pump_chunk_with_leftover_status(stage: ChunkStatus, leftover: &str) -> Bytes {
        let nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        let mut chunk =
            ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        chunk.status = stage;
        chunk
            .preserved_tags
            .lock()
            .unwrap()
            .put_string("status", leftover.to_string());
        chunk.to_pump_bytes().expect("chunk serializes")
    }

    #[test]
    fn pump_chunk_recorded_as_empty_recovers_its_leftover_status() {
        let bytes = pump_chunk_with_leftover_status(ChunkStatus::Empty, "minecraft:full");

        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("pump chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);

        let converted =
            ChunkData::pump_to_anvil_bytes(&bytes, Vector2::new(0, 0)).expect("chunk converts");
        let root = saved_root_tag(&converted);
        assert_eq!(root.get_string("status"), Some("minecraft:full"));
        assert_eq!(root.get_string("Status"), Some("minecraft:full"));
    }

    /// An older converter could export `Status` as empty next to the original `status`.
    #[test]
    fn empty_uppercase_status_falls_back_to_the_lowercase_one() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("Status", "minecraft:empty".to_string());
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    /// A `Status` this server can't read says no more about the chunk than an empty one.
    #[test]
    fn unknown_uppercase_status_falls_back_to_the_lowercase_one() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("Status", "minecraft:not_a_stage".to_string());
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    #[test]
    fn full_lowercase_status_survives_partial_uppercase_progress() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("Status", "minecraft:structure_starts".to_string());
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    /// A recorded stage past empty means the server has worked on the chunk since.
    #[test]
    fn pump_chunk_with_a_recorded_stage_ignores_its_leftover_status() {
        let bytes = pump_chunk_with_leftover_status(ChunkStatus::Features, "minecraft:full");

        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("pump chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Features);
    }

    /// Vanilla 26.4 only writes the lowercase label.
    #[test]
    fn chunk_with_only_the_lowercase_status_keeps_its_stage() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag.child_tags.remove("Status");
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    /// Older builds wrote `Status` and carried an outdated `status` along with it.
    #[test]
    fn uppercase_status_wins_over_a_stale_lowercase_one() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("status", "minecraft:empty".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    #[test]
    fn saving_writes_the_same_stage_under_both_status_labels() {
        let nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");

        let root = saved_root_tag(&chunk.to_bytes().expect("chunk serializes"));
        assert_eq!(root.get_string("status"), Some("minecraft:full"));
        assert_eq!(root.get_string("Status"), Some("minecraft:full"));
    }

    #[test]
    fn legacy_block_entity_recovery_marker_round_trips() -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::Ordering::Relaxed;
        let chunk_pos = Vector2::new(2, -3);
        let original = ChunkData::empty(chunk_pos.x, chunk_pos.y);

        original
            .section
            .block_entity_records_checked
            .store(false, Relaxed);

        original
            .preserved_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put_int("FixtureRootTag", 42);

        for state in [&Block::AIR, &Block::CHEST] {
            original.set_block_absolute_y(3, 80, 11, state.default_state.id);
            let expected = if state == &Block::AIR {
                vec![]
            } else {
                vec![BlockPos::new(35, 80, -37)]
            };
            for serialize in [ChunkData::to_bytes, ChunkData::to_pump_bytes] {
                let decoded = ChunkData::from_bytes(&serialize(&original)?, chunk_pos)?;
                assert_eq!(
                    decoded.legacy_block_entity_positions(),
                    Some(expected.clone())
                );
                assert!(!decoded.dirty.load(Relaxed));
                decoded.finish_block_entity_recovery();
                assert!(decoded.dirty.load(Relaxed));
                let checked = ChunkData::from_bytes(&serialize(&decoded)?, chunk_pos)?;
                assert_eq!(checked.legacy_block_entity_positions(), None);
                checked.finish_block_entity_recovery();
                assert!(!checked.dirty.load(Relaxed));
                assert_eq!(
                    checked
                        .preserved_tags
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get_int("FixtureRootTag"),
                    Some(42)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_pump_chunk_reads_and_rewrites_as_v4() {
        let [v0, v1, v2, v3] = WORLD_DATA_VERSION.to_be_bytes();
        #[rustfmt::skip]
        let legacy = [
            b'P', b'C', b'H', b'K', 1,
            v0, v1, v2, v3, // World data version.
            0, 0, 0, 0, 0, 0, 0, 0, // Chunk coordinates.
            255, 255, 255, 192, // Bottom Y = -64.
            9, 0, // Full status and flags.
            0, 0, 0, 0, 0, 0, 0, 0, // Inhabited time.
            0, 1, // One section.
            0, 0, 0, // Homogeneous air blocks.
            0, 41, // Raw biome ID from the legacy chunk.
            0, // Section light flags.
            0, 0, 0, 0, // Block ticks.
            0, 0, 0, 0, // Fluid ticks.
            0, 0, 0, 0, // Block entities.
        ];
        let chunk = ChunkData::internal_from_pump_bytes(&legacy, Vector2::new(0, 0))
            .expect("legacy chunk decodes");
        assert!(chunk.dirty.load(Ordering::Relaxed));
        assert_eq!(
            chunk.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(41)
        );
        let saved = chunk.internal_to_pump_bytes().expect("legacy chunk saves");
        assert_eq!(saved[4], PUMP_CHUNK_VERSION);
        let reloaded = ChunkData::internal_from_pump_bytes(&saved, Vector2::new(0, 0))
            .expect("upgraded v4 chunk decodes");
        assert!(!reloaded.dirty.load(Ordering::Relaxed));
        assert_eq!(
            reloaded.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(41)
        );
    }

    #[test]
    fn pump_biomes_resolve_by_name_when_raw_ids_change() {
        use crate::biome::custom;

        let old_id = 245;
        let new_id = 246;
        let name = "pumpkin_test:pump_saved_biome";
        custom::register(old_id, name);
        let chunk = ChunkData::empty(0, 0);
        {
            let mut sections = chunk.section.biome_sections.write().unwrap();
            sections[0] = BiomePalette::Homogeneous(old_id);
            sections[1] = BiomePalette::Homogeneous(Biome::PLAINS.id);
            sections[1].set(0, 0, 0, old_id)
        };

        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        assert_eq!(bytes[4], PUMP_CHUNK_VERSION);
        custom::register(old_id, "pumpkin_test:pump_reused_biome_id");
        assert!(matches!(
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)),
            Err(ChunkParsingError::MissingCustomBiome(missing)) if &*missing == name
        ));

        let converted = ChunkData::pump_to_anvil_bytes(&bytes, Vector2::new(0, 0))
            .expect("offline conversion preserves unregistered biomes");
        custom::register(new_id, name);
        let anvil = ChunkData::internal_from_bytes(&converted, Vector2::new(0, 0))
            .expect("converted chunk loads under the new registry");
        assert_eq!(
            anvil.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(new_id)
        );
        let chunk = ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0))
            .expect("chunk loads under the new registry");
        let sections = chunk.section.biome_sections.read().unwrap();
        assert_eq!(sections[0].get(0, 0, 0), new_id);
        assert_eq!(sections[1].get(0, 0, 0), new_id);
        assert_eq!(sections[1].get(1, 0, 0), Biome::PLAINS.id);
    }

    #[test]
    fn pump_biome_table_rejects_truncated_names() {
        let mut table: &[u8] = &[0, 1, 245, 0, 4, b'a'];
        assert!(matches!(
            read_pump_biome_names(&mut table, |id, _| Some(id)),
            Err(ChunkParsingError::ErrorDeserializingChunk(_))
        ));
    }

    #[test]
    fn chunk_without_y_pos_uses_the_lowest_biome_section() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        // The datafixer writes Y as an int, so the test must too.
        let bytes = test_chunk(vec![test_section(-4, "minecraft:stone", true)]).write();
        let chunk =
            ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("chunk without yPos parses");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, -64, 0),
            Some(Block::STONE.default_state.id)
        );
    }

    #[test]
    fn chunk_with_int_y_sections_keeps_every_section() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let bytes = test_chunk(vec![
            test_section(-4, "minecraft:stone", true),
            test_section(0, "minecraft:dirt", true),
        ])
        .write();
        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("int Y chunk parses");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, -64, 0),
            Some(Block::STONE.default_state.id)
        );
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::DIRT.default_state.id)
        );
    }

    #[test]
    fn chunk_with_mixed_numeric_y_tags_keeps_sections() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        // What a real upgraded chunk looks like: the map's own sections store Y
        // as a byte, the datafixer writes ints. The int section must still land
        // at its own height instead of collapsing to Y = 0.
        let mut byte_section = test_section(-4, "minecraft:air", true);
        byte_section.put_byte("Y", -4);

        let bytes = test_chunk(vec![
            byte_section,
            test_section(0, "minecraft:stone", true),
            test_section(4, "minecraft:dirt", true),
        ])
        .write();
        let chunk =
            ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("mixed Y chunk parses");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::STONE.default_state.id)
        );
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 64, 0),
            Some(Block::DIRT.default_state.id)
        );
    }

    #[test]
    fn fallback_ignores_light_only_sections_below_zero() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        // Old worlds keep a light grid at Y = -1 after the upgrade. It has no
        // biomes and must not decide where the chunk starts.
        let mut light_section = NbtCompound::new();
        light_section.put_byte("Y", -1);
        light_section.put(
            "BlockLight",
            NbtTag::ByteArray(vec![0x0Fi8; 2048].into_boxed_slice()),
        );

        let bytes = test_chunk(vec![
            light_section,
            test_section(0, "minecraft:stone", true),
        ])
        .write();
        let chunk =
            ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("light section ignored");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::STONE.default_state.id)
        );
        assert_eq!(chunk.section.get_block_absolute_y(0, -1, 0), None);
    }

    #[test]
    fn fallback_never_goes_above_zero() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let bytes = test_chunk(vec![test_section(1, "minecraft:stone", true)]).write();
        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("caps at zero");
        // The only section sits at Y=1, so the cap has to bring the chunk down
        // to Y=0. Without the cap the chunk would start at Y=1 and a block at
        // Y=0 would be out of range.
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::AIR.default_state.id)
        );
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 16, 0),
            Some(Block::STONE.default_state.id)
        );
    }

    #[test]
    fn chunk_without_y_pos_or_biomes_still_fails() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let mut light_section = NbtCompound::new();
        light_section.put_byte("Y", -1);
        light_section.put(
            "BlockLight",
            NbtTag::ByteArray(vec![0x0Fi8; 2048].into_boxed_slice()),
        );

        let bytes = test_chunk(vec![light_section]).write();
        let Err(error) = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)) else {
            panic!("chunk without yPos and without biomes must fail");
        };
        assert!(format!("{error:?}").contains("Missing yPos"));
    }

    #[test]
    fn extract_u16_array_from_vanilla_compound_palette() {
        let mut entry1 = NbtCompound::new();
        entry1.put_string("Name", "minecraft:stone".to_string());

        let mut entry2 = NbtCompound::new();
        entry2.put_string("Name", "minecraft:repeater".to_string());
        let mut props = NbtCompound::new();
        props.put_string("facing", "north".to_string());
        props.put_string("delay", "2".to_string());
        props.put_string("locked", "false".to_string());
        props.put_string("powered", "false".to_string());
        entry2.put_compound("Properties", props);

        let list_tag = NbtTag::List(vec![NbtTag::Compound(entry1), NbtTag::Compound(entry2)]);
        let result = extract_u16_array(&list_tag).expect("should extract palette");

        assert_eq!(result.len(), 2);
        assert_eq!(result[0], Block::STONE.default_state.id);

        let repeater_state = Block::REPEATER
            .from_properties(&[
                pumpkin_data::Property::Facing(pumpkin_data::block_properties::Facing::North),
                pumpkin_data::Property::Delay(2),
                pumpkin_data::Property::Locked(false),
                pumpkin_data::Property::Powered(false),
            ])
            .to_state_id(&Block::REPEATER);
        assert_eq!(result[1], repeater_state);
    }

    #[test]
    fn extract_u8_array_resolves_runtime_biome_names() {
        crate::biome::custom::register(250, "pumpkin_test:custom_biome");
        let list_tag = NbtTag::List(vec![NbtTag::String(
            "pumpkin_test:custom_biome".to_string().into(),
        )]);
        let result = extract_u8_array(&list_tag)
            .expect("biome names should resolve")
            .expect("should extract biome palette");

        assert_eq!(&*result, &[250]);
    }

    #[test]
    fn extract_u8_array_from_vanilla_string_palette() {
        let list_tag = NbtTag::List(vec![
            NbtTag::String("minecraft:plains".to_string().into()),
            NbtTag::String("minecraft:the_void".to_string().into()),
        ]);
        let result = extract_u8_array(&list_tag)
            .expect("biome names should resolve")
            .expect("should extract biome palette");

        assert_eq!(result.len(), 2);
        assert_eq!(
            result[0],
            pumpkin_data::biome::Biome::from_name("plains").unwrap().id
        );
        assert_eq!(
            result[1],
            pumpkin_data::biome::Biome::from_name("the_void")
                .unwrap()
                .id
        );
    }

    /// A chunk whose open-sky sections are uniform, the shape the light pass produces.
    fn chunk_with_uniform_sky(top_lit_section: usize) -> ChunkData {
        chunk_with_sky(|index| match index {
            i if i < top_lit_section => LightContainer::Empty(0),
            i if i == top_lit_section => LightContainer::new_filled(7),
            _ => LightContainer::Empty(15),
        })
    }

    fn chunk_with_sky(sky: impl Fn(usize) -> LightContainer) -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        chunk
            .light_populated
            .store(true, std::sync::atomic::Ordering::Relaxed);
        {
            let mut light = chunk
                .light_engine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            light.sky_light = (0..count).map(sky).collect();
            light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        };
        chunk
    }

    fn sky_levels(chunk: &ChunkData) -> Vec<u8> {
        chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sky_light
            .iter()
            .map(|container| container.get(0, 0, 0))
            .collect()
    }

    #[test]
    fn uniform_open_sky_sections_survive_the_disk_round_trip() {
        let top_lit_section = 5;
        let chunk = chunk_with_uniform_sky(top_lit_section);
        let before = sky_levels(&chunk);

        let bytes = chunk.to_bytes().expect("serializes");
        let reloaded = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("deserializes");

        assert_eq!(
            sky_levels(&reloaded),
            before,
            "sections above {top_lit_section} are omitted from disk and must reload as open sky"
        );
    }

    fn assert_sky_round_trip(chunk: &ChunkData) {
        let before = sky_levels(chunk);
        let bytes = chunk.to_bytes().expect("serializes");
        let reloaded = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("deserializes");
        assert_eq!(sky_levels(&reloaded), before);
    }

    #[test]
    fn uniform_sky_sections_survive_the_pump_round_trip() {
        let chunk = chunk_with_sky(|index| match index {
            0..=2 => LightContainer::Empty(0),
            3..=5 => LightContainer::Empty(9),
            6 => LightContainer::new_filled(7),
            _ => LightContainer::Empty(15),
        });
        let before = sky_levels(&chunk);
        let bytes = chunk.to_pump_bytes().expect("serializes");
        let reloaded = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("deserializes");
        assert_eq!(sky_levels(&reloaded), before);
    }

    /// An upgraded chunk keeps its real stage in `retrogen` until it is saved again.
    #[test]
    fn pump_chunk_recovers_its_leftover_retrogen_status() {
        let nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        let mut chunk =
            ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        chunk.status = ChunkStatus::Empty;
        let mut retrogen = NbtCompound::new();
        retrogen.put_string("target_status", "minecraft:full".to_string());
        let mut preserved = chunk.preserved_tags.lock().unwrap();
        preserved.put_string("status", "minecraft:noise_biomes".to_string());
        preserved.put_compound("retrogen", retrogen);
        drop(preserved);

        let bytes = chunk.to_pump_bytes().expect("chunk serializes");
        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("pump chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    #[test]
    fn pump_uniform_light_level_above_15_is_rejected() {
        let mut buf: &[u8] = &[16];
        assert!(
            read_pump_light(
                &mut buf,
                PUMP_SKY_LIGHT_UNIFORM,
                PUMP_SKY_LIGHT_FULL,
                PUMP_SKY_LIGHT_UNIFORM,
                "sky light",
            )
            .is_err()
        );
    }

    fn observer_tick(x: i32, y: i32) -> ScheduledTick<&'static Block> {
        ScheduledTick {
            delay: 2,
            priority: TickPriority::Normal,
            position: BlockPos::new(x, y, 1),
            value: &Block::OBSERVER,
        }
    }

    #[test]
    fn chunk_writers_reject_oversized_nbt() {
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_custom_data("plugin", "text", NbtTag::String("x".repeat(65_536).into()));
        let mut entity = NbtCompound::new();
        entity.put_string("text", "x".repeat(65_536));
        let entities = ChunkEntityData {
            x: 0,
            z: 0,
            data: vec![entity].into(),
            live: false.into(),
            activation_lock: std::sync::Arc::default(),
            activation_revision: 0.into(),
            generation_pending_sync: false.into(),
            applied_generation: 0.into(),
            dirty: true.into(),
        };
        for result in [chunk.to_bytes(), chunk.to_pump_bytes(), entities.to_bytes()] {
            assert!(matches!(
                result,
                Err(ChunkSerializingError::ErrorSerializingChunk(
                    pumpkin_nbt::Error::LargeLength(65_536)
                ))
            ));
        }
    }

    #[test]
    fn saved_ticks_outside_the_chunk_are_dropped() {
        // Vanilla `SavedTick.filterTickListForChunk`; x = 32 is chunk (2, 0).
        let chunk = ChunkData::empty_sync(0, 0);
        for (order, x) in [(0, 1), (1, 32)] {
            chunk
                .block_ticks
                .schedule_tick(&observer_tick(x, 64), 0, order);
        }
        let pump = chunk.internal_to_pump_bytes().expect("chunk saves");
        let anvil = chunk.internal_to_bytes().expect("chunk saves");
        for bytes in [&pump[..], &anvil[..]] {
            let reloaded =
                ChunkData::internal_from_bytes(bytes, Vector2::new(0, 0)).expect("chunk loads");
            let kept: Vec<_> = reloaded
                .block_ticks
                .to_vec()
                .iter()
                .map(|tick| tick.position.0.x)
                .collect();
            assert_eq!(kept, [1]);
        }
    }

    #[test]
    fn pump_format_reloads_every_saved_tick() {
        // The writer has no tick limit, so the reader must not have one either.
        let chunk = ChunkData::empty_sync(0, 0);
        let mut order = 0;
        for y in -64..256 {
            for x in 0..16 {
                for z in 0..16 {
                    let mut tick = observer_tick(x, y);
                    tick.position = BlockPos::new(x, y, z);
                    chunk.block_ticks.schedule_tick(&tick, 0, order);
                    order += 1;
                }
            }
        }
        assert!(order > 65_536);
        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        let reloaded =
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).expect("chunk loads");
        assert_eq!(reloaded.block_ticks.to_vec().len() as i64, order);
    }

    #[test]
    fn pump_format_keeps_overdue_and_long_tick_delays() {
        let chunk = ChunkData::empty_sync(0, 0);
        for (x, delay) in [(1, 2), (2, 300)] {
            chunk.block_ticks.schedule_tick(
                &ScheduledTick {
                    delay,
                    priority: TickPriority::Normal,
                    position: BlockPos::new(x, 64, 1),
                    value: &Block::OBSERVER,
                },
                0,
                i64::from(x),
            );
        }
        // Eight ticks later the first one is overdue.
        chunk.block_ticks.advance_clock(10);

        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        let reloaded =
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).expect("reads v4");
        let delays: Vec<_> = reloaded
            .block_ticks
            .to_vec()
            .iter()
            .map(|tick| tick.delay)
            .collect();
        assert_eq!(delays, [-8, 290]);
    }

    #[test]
    fn pump_format_writes_v4_and_rejects_future_versions() {
        let chunk = chunk_with_sky(|index| match index {
            0 => LightContainer::new_filled(12),
            1 => LightContainer::Empty(0),
            _ => LightContainer::Empty(15),
        });
        let before = sky_levels(&chunk);
        let v4_bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        assert_eq!(v4_bytes[4], PUMP_CHUNK_VERSION);

        let reloaded =
            ChunkData::internal_from_pump_bytes(&v4_bytes, Vector2::new(0, 0)).expect("reads v4");
        assert_eq!(sky_levels(&reloaded), before);

        let mut future_bytes = v4_bytes.to_vec();
        future_bytes[4] = PUMP_CHUNK_VERSION + 1;
        assert!(matches!(
            ChunkData::internal_from_pump_bytes(&future_bytes, Vector2::new(0, 0)),
            Err(ChunkParsingError::UnsupportedPumpVersion(v)) if v == PUMP_CHUNK_VERSION + 1
        ));
        // The chunk system keeps refused chunks instead of regenerating them.
        let refused = ChunkData::from_bytes(&future_bytes.into(), Vector2::new(0, 0));
        assert!(refused.is_err_and(|err| err.is_unsupported_version()));
    }

    #[test]
    fn pump_format_persists_cached_sky_light_height() {
        let chunk = chunk_with_sky(|_| LightContainer::Empty(15));
        let _ = crate::lighting::SkyLightHeightMigration::get(&chunk);
        chunk
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .child_tags
            .clear();
        let height = crate::lighting::SkyLightHeightMigration::get(&chunk);

        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        let reloaded =
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).expect("reads v2");
        assert!(crate::lighting::SkyLightHeightMigration::fast_load_flag(
            &reloaded
        ));
        assert_eq!(
            crate::lighting::SkyLightHeightMigration::get(&reloaded),
            height
        );
    }

    #[test]
    fn all_uniform_sky_sections_survive_the_disk_round_trip() {
        // Fully open sky
        assert_sky_round_trip(&chunk_with_sky(|_| LightContainer::Empty(15)));
        // Fully dark
        assert_sky_round_trip(&chunk_with_sky(|_| LightContainer::Empty(0)));
        // Uniform but neither dark nor open, under open sky
        assert_sky_round_trip(&chunk_with_sky(|index| match index {
            0..=2 => LightContainer::Empty(0),
            3..=5 => LightContainer::Empty(9),
            _ => LightContainer::Empty(15),
        }));
        // Dark sections at the top of the column
        assert_sky_round_trip(&chunk_with_sky(|index| match index {
            0..=10 => LightContainer::Empty(15),
            _ => LightContainer::Empty(0),
        }));
    }

    /// A vanilla chunk carries tags this server has no field for. Dropping them
    /// on save destroys map data: `structures` is what makes a village a
    /// village to every structure-aware feature, and the generation-phase tags
    /// decide what still has to happen to a chunk that is not finished yet.
    #[test]
    fn saving_keeps_the_top_level_tags_this_server_never_reads() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);

        let mut structures = NbtCompound::new();
        structures.put("starts", NbtTag::Compound(NbtCompound::new()));
        structures.put("References", NbtTag::Compound(NbtCompound::new()));
        nbt.root_tag.put("structures", NbtTag::Compound(structures));
        nbt.root_tag.put(
            "PostProcessing",
            NbtTag::List(vec![NbtTag::List(Vec::new())]),
        );
        nbt.root_tag.put(
            "carving_mask",
            NbtTag::ByteArray(vec![1i8, 2, 3].into_boxed_slice()),
        );
        nbt.root_tag.put_long("LastUpdate", 1_287_805);

        let written = nbt.root_tag.clone();
        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        let saved = chunk.to_bytes().expect("chunk serializes");

        let mut cursor = std::io::Cursor::new(saved.as_ref());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let reloaded = pumpkin_nbt::Nbt::read(&mut reader).expect("saved chunk parses");

        for key in ["structures", "PostProcessing", "carving_mask", "LastUpdate"] {
            assert_eq!(
                reloaded.root_tag.get(key),
                written.get(key),
                "{key} did not survive the save"
            );
        }
    }

    /// `MODELLED_ROOT_TAGS` can fall behind the writer. When it does, the name
    /// lands in the preserved bag as well, and the value the server computed
    /// still has to be the one that reaches disk — a stale tag winning would be
    /// a worse bug than the dropped tags this preservation exists to prevent.
    #[test]
    fn a_preserved_tag_never_shadows_one_this_server_owns() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        chunk
            .preserved_tags
            .lock()
            .unwrap()
            .put_int("DataVersion", 1);

        let saved = chunk.to_bytes().expect("chunk serializes");
        let mut cursor = std::io::Cursor::new(saved.as_ref());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let reloaded = pumpkin_nbt::Nbt::read(&mut reader).expect("saved chunk parses");

        assert_eq!(
            reloaded.root_tag.get_int("DataVersion"),
            Some(WORLD_DATA_VERSION)
        );
    }

    #[test]
    fn dense_pump_refuses_legacy_readers_only_above_the_old_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let pos = Vector2::new(0, 0);
        let chunk = ChunkData::empty(0, 0);
        let last = BlockPos::new(0, 256, 0);
        {
            let mut records = chunk.pending_block_entities.lock().unwrap();
            for index in 0..=65_536 {
                let p = BlockPos::new(index % 16, index / 256, (index / 16) % 16);
                let mut nbt = NbtCompound::new();
                nbt.put_int("x", p.0.x);
                nbt.put_int("y", p.0.y);
                nbt.put_int("z", p.0.z);
                nbt.put_string("id", "minecraft:barrel".to_owned());
                records.insert(p, nbt);
            }
        }
        let version = |bytes: &[u8]| i32::from_be_bytes(bytes[5..9].try_into().unwrap());
        let dense = chunk.to_pump_bytes()?;
        // The old reader makes this check before decoding the count.
        assert!(matches!(
            check_chunk_data_version(version(&dense)),
            Err(ChunkParsingError::UnsupportedDataVersion(_))
        ));
        let decoded = ChunkData::internal_from_pump_bytes(&dense, pos)?;
        assert!(
            decoded
                .pending_block_entities
                .lock()
                .unwrap()
                .remove(&last)
                .is_some()
        );
        let ordinary = decoded.to_pump_bytes()?;
        assert_eq!(version(&ordinary), WORLD_DATA_VERSION);
        assert_eq!(
            ChunkData::internal_from_pump_bytes(&ordinary, pos)?
                .pending_block_entities
                .lock()
                .unwrap()
                .len(),
            65_536
        );
        let mut malformed = ordinary.to_vec();
        malformed[5..9].copy_from_slice(&dense[5..9]);
        assert!(ChunkData::internal_from_pump_bytes(&malformed, pos).is_err());
        malformed[22] = dense[22];
        assert!(ChunkData::internal_from_pump_bytes(&malformed, pos).is_err());
        let mut invalid = dense.to_vec();
        invalid[4] = 3;
        assert!(ChunkData::internal_from_pump_bytes(&invalid, pos).is_err());
        invalid[4] = 4;
        invalid[5..9].copy_from_slice(&(-1i32).to_be_bytes());
        assert!(ChunkData::internal_from_pump_bytes(&invalid, pos).is_err());
        Ok(())
    }

    #[test]
    fn chunk_rejects_older_data_version() {
        use crate::chunk::{ChunkData, ChunkEntityData};
        use pumpkin_util::math::vector2::Vector2;

        let mut old_anvil = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        old_anvil
            .root_tag
            .put_int("DataVersion", MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1);
        assert!(matches!(
            ChunkData::from_bytes(&old_anvil.write(), Vector2::new(0, 0)),
            Err(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));

        let valid = ChunkData::from_bytes(
            &test_chunk(vec![test_section(-4, "minecraft:stone", true)]).write(),
            Vector2::new(0, 0),
        )
        .expect("current version chunk parses");
        let mut pump_bytes = valid.to_pump_bytes().expect("pump serializes").to_vec();
        pump_bytes[5..9].copy_from_slice(&(MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1).to_be_bytes());
        assert!(matches!(
            ChunkData::from_bytes(&pump_bytes.into(), Vector2::new(0, 0)),
            Err(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));

        let mut old_entity = NbtCompound::new();
        old_entity.put_int("DataVersion", MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1);
        old_entity.put("Position", NbtTag::IntArray(vec![0, 0]));
        let old_entity_bytes = pumpkin_nbt::Nbt::new(String::new(), old_entity).write();
        assert!(matches!(
            ChunkEntityData::from_bytes(&old_entity_bytes, Vector2::new(0, 0)),
            Err(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));
    }
}
