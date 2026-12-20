use std::path::{Path, PathBuf};

use bytes::Bytes;
use pumpkin_config::chunk::{AnvilChunkConfig, ChunkConfig};
use pumpkin_util::math::vector2::Vector2;
use rayon::prelude::*;
use thiserror::Error;
use tracing::warn;

use crate::chunk::{
    ChunkData, ChunkEntityData, ChunkParsingError, ChunkReadingError, ChunkWritingError,
    format::{
        PUMP_CHUNK_VERSION,
        anvil::{AnvilRegion, CHUNK_COUNT, REGION_SIZE, SingleChunkDataSerializer},
        linear::LinearV2File,
        pump::{PUMP_CHUNK_MAGIC, PumpFile},
    },
    io::RegionFile,
};

#[derive(Error, Debug)]
pub enum ChunkConversionError {
    #[error("Failed reading source chunk: {0}")]
    Read(#[from] ChunkReadingError),
    #[error("Failed writing target chunk: {0}")]
    Write(#[from] ChunkWritingError),
    #[error("I/O error during conversion: {0}")]
    Io(#[from] std::io::Error),
    #[error("Legacy chunk ({chunk_x}, {chunk_z}) in {path} cannot be upgraded: {source}")]
    IncompatibleLegacyChunk {
        path: String,
        chunk_x: i32,
        chunk_z: i32,
        #[source]
        source: ChunkParsingError,
    },
    #[error(
        "{0}. No region was modified; move that region file out of the world folder to \
         isolate it, then restart"
    )]
    LegacyUpgradePreflight(Box<Self>),
    #[error("Chunk ({chunk_x}, {chunk_z}) in region {path} cannot be force-upgraded: {source}")]
    IncompatibleForceUpgradeChunk {
        path: String,
        chunk_x: i32,
        chunk_z: i32,
        #[source]
        source: ChunkParsingError,
    },
    #[error(
        "Entity chunk ({chunk_x}, {chunk_z}) in region {path} cannot be force-upgraded: {source}"
    )]
    IncompatibleForceUpgradeEntityChunk {
        path: String,
        chunk_x: i32,
        chunk_z: i32,
        #[source]
        source: ChunkReadingError,
    },
    #[error("Failed to preflight force-upgrade region {path}: {source}")]
    ForceUpgradeRegion {
        path: String,
        #[source]
        source: Box<Self>,
    },
    #[error(
        "{0}. No world files were modified; move the reported region file out of the world folder \
         to isolate it, then repair or replace it before retrying"
    )]
    ForceUpgradePreflight(Box<Self>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionFormat {
    Anvil,
    Linear,
    Pump,
}

impl RegionFormat {
    #[must_use]
    pub const fn from_config(config: &ChunkConfig) -> Self {
        match config {
            ChunkConfig::Anvil(_) => Self::Anvil,
            ChunkConfig::Linear => Self::Linear,
            ChunkConfig::Pump => Self::Pump,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Anvil => "anvil",
            Self::Linear => "linear",
            Self::Pump => "pump",
        }
    }

    #[must_use]
    pub fn file_name(self, region: Vector2<i32>) -> String {
        match self {
            Self::Anvil => AnvilRegion::file_name(region),
            Self::Linear => LinearV2File::file_name(region),
            Self::Pump => PumpFile::file_name(region),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConversionStats {
    pub regions_converted: usize,
    pub chunks_converted: usize,
}

impl ConversionStats {
    const fn add(&mut self, other: Self) {
        self.regions_converted += other.regions_converted;
        self.chunks_converted += other.chunks_converted;
    }
}

/// Parses a region filename (`r.<x>.<z>.<ext>`) into its region coordinates and format.
#[must_use]
pub fn parse_region_file_name(file_name: &str) -> Option<(Vector2<i32>, RegionFormat)> {
    let rest = file_name.strip_prefix("r.")?;
    let (x_str, rest) = rest.split_once('.')?;
    let (z_str, ext) = rest.split_once('.')?;
    let x = x_str.parse::<i32>().ok()?;
    let z = z_str.parse::<i32>().ok()?;
    let format = match ext {
        "mca" => RegionFormat::Anvil,
        "linear" => RegionFormat::Linear,
        "pump" => RegionFormat::Pump,
        _ => return None,
    };
    Some((Vector2::new(x, z), format))
}

fn transcode_payload(
    payload: Bytes,
    chunk_pos: Vector2<i32>,
    dst_format: RegionFormat,
) -> Result<Bytes, ChunkConversionError> {
    match dst_format {
        RegionFormat::Pump => {
            if !payload.starts_with(&PUMP_CHUNK_MAGIC) {
                match ChunkData::internal_from_bytes(&payload, chunk_pos) {
                    Ok(chunk) => {
                        return chunk.internal_to_pump_bytes().map_err(|err| {
                            ChunkWritingError::ChunkSerializingError(err.to_string()).into()
                        });
                    }
                    Err(err @ ChunkParsingError::UnsupportedDataVersion(_)) => {
                        return Err(ChunkReadingError::ParsingError(err).into());
                    }
                    Err(_) => {
                        if let Err(err) = ChunkEntityData::from_bytes(&payload, chunk_pos)
                            && err.is_unsupported_data_version()
                        {
                            return Err(err.into());
                        }
                    }
                }
            }
        }
        RegionFormat::Anvil | RegionFormat::Linear => {
            if payload.starts_with(&PUMP_CHUNK_MAGIC) {
                return Ok(ChunkData::pump_to_anvil_bytes(&payload, chunk_pos)
                    .map_err(ChunkReadingError::ParsingError)?);
            }
        }
    }
    Ok(payload)
}

fn transcode_chunks<Src: RegionFile, Dst: RegionFile>(
    src: &Src,
    dst: &mut Dst,
    region: Vector2<i32>,
    dst_format: RegionFormat,
    dst_config: &Dst::Config,
    src_overwrites_dst: bool,
) -> Result<usize, ChunkConversionError> {
    let mut raw_chunks = Vec::new();
    for index in 0..CHUNK_COUNT {
        if !src_overwrites_dst && dst.read_chunk(index)?.is_some() {
            continue;
        }
        if let Some(raw) = src.read_chunk(index)? {
            raw_chunks.push((index, raw));
        }
    }

    let encoded: Result<Vec<(usize, Dst::Encoded)>, ChunkConversionError> = raw_chunks
        .into_par_iter()
        .map(|(index, raw)| {
            let chunk_pos = Vector2::new(
                region.x * REGION_SIZE as i32 + (index % REGION_SIZE) as i32,
                region.y * REGION_SIZE as i32 + (index / REGION_SIZE) as i32,
            );
            let decoded = Src::decode_chunk(raw)?;
            let payload = transcode_payload(decoded, chunk_pos, dst_format)?;
            let encoded = Dst::encode_chunk(payload, dst_config)?;
            Ok((index, encoded))
        })
        .collect();
    let encoded = encoded?;
    let count = encoded.len();
    for (index, chunk) in encoded {
        dst.stage_chunk(index, chunk);
    }
    if dst.has_staged() {
        dst.flush(true).map_err(ChunkWritingError::IoError)?;
    }
    Ok(count)
}

fn convert_into_dst<Dst: RegionFile>(
    src_path: &Path,
    src_format: RegionFormat,
    dst_path: &Path,
    dst_format: RegionFormat,
    region: Vector2<i32>,
    dst_config: &Dst::Config,
    remove_source: bool,
) -> Result<usize, ChunkConversionError> {
    if src_path == dst_path {
        return Ok(0);
    }

    let src_mtime = std::fs::metadata(src_path).and_then(|m| m.modified()).ok();
    let dst_mtime = std::fs::metadata(dst_path).and_then(|m| m.modified()).ok();
    let src_overwrites_dst = match (src_mtime, dst_mtime) {
        (Some(s), Some(d)) => s >= d,
        _ => true,
    };

    let mut dst = Dst::open(dst_path, region)?;
    let mut external_files = Vec::new();
    let count = match src_format {
        RegionFormat::Anvil => {
            let src = AnvilRegion::open(src_path, region)?;
            if remove_source {
                external_files = src.external_chunk_paths();
            }
            transcode_chunks(
                &src,
                &mut dst,
                region,
                dst_format,
                dst_config,
                src_overwrites_dst,
            )?
        }
        RegionFormat::Linear => {
            let src = LinearV2File::open(src_path, region)?;
            transcode_chunks(
                &src,
                &mut dst,
                region,
                dst_format,
                dst_config,
                src_overwrites_dst,
            )?
        }
        RegionFormat::Pump => {
            let src = PumpFile::open(src_path, region)?;
            transcode_chunks(
                &src,
                &mut dst,
                region,
                dst_format,
                dst_config,
                src_overwrites_dst,
            )?
        }
    };
    drop(dst);

    if remove_source {
        std::fs::remove_file(src_path)?;
        for external in external_files {
            if let Err(err) = std::fs::remove_file(&external)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                warn!(
                    "Failed to remove external chunk {}: {err}",
                    external.display()
                );
            }
        }
    }

    Ok(count)
}

/// Converts a single region file at `src_path` into the format configured by `target`.
pub fn convert_region(
    src_path: &Path,
    src_format: RegionFormat,
    region: Vector2<i32>,
    target: &ChunkConfig,
    remove_source: bool,
) -> Result<usize, ChunkConversionError> {
    let dst_format = RegionFormat::from_config(target);
    if src_format == dst_format {
        return Ok(0);
    }
    let dst_path = src_path.with_file_name(dst_format.file_name(region));
    match target {
        ChunkConfig::Anvil(config) => convert_into_dst::<AnvilRegion>(
            src_path,
            src_format,
            &dst_path,
            dst_format,
            region,
            config,
            remove_source,
        ),
        ChunkConfig::Linear => convert_into_dst::<LinearV2File>(
            src_path,
            src_format,
            &dst_path,
            dst_format,
            region,
            &(),
            remove_source,
        ),
        ChunkConfig::Pump => convert_into_dst::<PumpFile>(
            src_path,
            src_format,
            &dst_path,
            dst_format,
            region,
            &(),
            remove_source,
        ),
    }
}

fn is_legacy_pump_chunk(payload: &[u8]) -> bool {
    payload.starts_with(&PUMP_CHUNK_MAGIC)
        && payload.get(4).is_some_and(|&v| v < PUMP_CHUNK_VERSION)
}

/// Decodes every legacy chunk of a region into its v4 payload without writing anything.
fn collect_pump_region_upgrades(
    file: &PumpFile,
    path: &Path,
    region: Vector2<i32>,
) -> Result<Vec<(usize, Bytes)>, ChunkConversionError> {
    let mut raw_chunks = Vec::new();
    for index in 0..CHUNK_COUNT {
        if let Some(raw) = file.read_chunk(index)? {
            raw_chunks.push((index, raw));
        }
    }

    let upgraded: Result<Vec<Option<(usize, Bytes)>>, ChunkConversionError> = raw_chunks
        .into_par_iter()
        .map(|(index, raw)| {
            let payload = PumpFile::decode_chunk(raw)?;
            if !is_legacy_pump_chunk(&payload) {
                return Ok(None);
            }
            let chunk_pos = Vector2::new(
                region.x * REGION_SIZE as i32 + (index % REGION_SIZE) as i32,
                region.y * REGION_SIZE as i32 + (index / REGION_SIZE) as i32,
            );
            let pump_bytes =
                ChunkData::upgrade_pump_chunk_bytes(&payload, chunk_pos).map_err(|source| {
                    ChunkConversionError::IncompatibleLegacyChunk {
                        path: path.display().to_string(),
                        chunk_x: chunk_pos.x,
                        chunk_z: chunk_pos.y,
                        source,
                    }
                })?;
            let encoded = PumpFile::encode_chunk(pump_bytes, &())?;
            Ok(Some((index, encoded)))
        })
        .collect();
    Ok(upgraded?.into_iter().flatten().collect())
}

fn upgrade_pump_region(path: &Path, region: Vector2<i32>) -> Result<usize, ChunkConversionError> {
    let mut file = PumpFile::open(path, region)?;
    let upgraded = collect_pump_region_upgrades(&file, path, region)?;
    let count = upgraded.len();
    for (index, chunk) in upgraded {
        file.stage_chunk(index, chunk);
    }
    if file.has_staged() {
        file.flush(true).map_err(ChunkWritingError::IoError)?;
    }
    Ok(count)
}

fn discover_dimension_folders(root_folder: &Path) -> Vec<PathBuf> {
    let mut dim_folders = vec![
        root_folder.to_path_buf(),
        root_folder.join("DIM-1"),
        root_folder.join("DIM1"),
    ];

    let dimensions_dir = root_folder.join("dimensions");
    if let Ok(namespaces) = std::fs::read_dir(&dimensions_dir) {
        for ns_entry in namespaces.flatten() {
            if let Ok(dims) = std::fs::read_dir(ns_entry.path()) {
                for dim_entry in dims.flatten() {
                    dim_folders.push(dim_entry.path());
                }
            }
        }
    }
    dim_folders
}

type ForceUpgradeTarget = (PathBuf, Vector2<i32>, RegionFormat, bool);

fn discover_force_upgrade_targets(
    root_folder: &Path,
) -> Result<Vec<ForceUpgradeTarget>, ChunkConversionError> {
    let mut targets = Vec::new();
    for dim_folder in discover_dimension_folders(root_folder) {
        for (subfolder, is_entities) in [("region", false), ("entities", true)] {
            let folder = dim_folder.join(subfolder);
            let entries = match std::fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            };
            for entry in entries {
                let entry = entry?;
                let file_name = entry.file_name();
                if let Some(name_str) = file_name.to_str()
                    && let Some((region, format)) = parse_region_file_name(name_str)
                {
                    targets.push((entry.path(), region, format, is_entities));
                }
            }
        }
    }
    Ok(targets)
}

fn preflight_force_upgrade_pump_region(
    path: &Path,
    region: Vector2<i32>,
    is_entities: bool,
) -> Result<(), ChunkConversionError> {
    let file = PumpFile::open(path, region)?;
    for index in 0..CHUNK_COUNT {
        let Some(raw) = file.read_chunk(index)? else {
            continue;
        };
        let payload = PumpFile::decode_chunk(raw)?;
        let chunk_pos = Vector2::new(
            region.x * REGION_SIZE as i32 + (index % REGION_SIZE) as i32,
            region.y * REGION_SIZE as i32 + (index / REGION_SIZE) as i32,
        );
        if is_entities {
            ChunkEntityData::from_bytes(&payload, chunk_pos).map_err(|source| {
                ChunkConversionError::IncompatibleForceUpgradeEntityChunk {
                    path: path.display().to_string(),
                    chunk_x: chunk_pos.x,
                    chunk_z: chunk_pos.y,
                    source,
                }
            })?;
        } else if payload.starts_with(&PUMP_CHUNK_MAGIC) {
            ChunkData::upgrade_pump_chunk_bytes(&payload, chunk_pos).map_err(|source| {
                ChunkConversionError::IncompatibleForceUpgradeChunk {
                    path: path.display().to_string(),
                    chunk_x: chunk_pos.x,
                    chunk_z: chunk_pos.y,
                    source,
                }
            })?;
        } else {
            let chunk = ChunkData::internal_from_bytes(&payload, chunk_pos)
                .map_err(ChunkReadingError::ParsingError)?;
            chunk
                .internal_to_pump_bytes()
                .map_err(|err| ChunkWritingError::ChunkSerializingError(err.to_string()))?;
        }
    }
    Ok(())
}

/// Upgrades any legacy `PCHK` v1/v2 chunks in `.pump` region files under `root_folder` to v3.
pub fn upgrade_pump_world(root_folder: &Path) -> Result<ConversionStats, ChunkConversionError> {
    let mut pump_regions = Vec::new();
    for dim_folder in discover_dimension_folders(root_folder) {
        let region_dir = dim_folder.join("region");
        let Ok(entries) = std::fs::read_dir(&region_dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry?;
            let file_name = entry.file_name();
            if let Some(name_str) = file_name.to_str()
                && let Some((region, RegionFormat::Pump)) = parse_region_file_name(name_str)
            {
                pump_regions.push((entry.path(), region));
            }
        }
    }

    if pump_regions.is_empty() {
        return Ok(ConversionStats::default());
    }

    // Preflight every region read-only first, so one incompatible chunk cannot leave the
    // world half-upgraded and startup failing after other regions were already rewritten.
    let preflight: Result<Vec<()>, ChunkConversionError> = pump_regions
        .par_iter()
        .map(|(path, region)| {
            let file = PumpFile::open(path, *region)?;
            collect_pump_region_upgrades(&file, path, *region).map(drop)
        })
        .collect();
    preflight.map_err(|err| ChunkConversionError::LegacyUpgradePreflight(Box::new(err)))?;

    let counts: Result<Vec<usize>, ChunkConversionError> = pump_regions
        .into_par_iter()
        .map(|(path, region)| upgrade_pump_region(&path, region))
        .collect();
    let counts = counts?;

    Ok(ConversionStats {
        regions_converted: counts.iter().filter(|&&c| c > 0).count(),
        chunks_converted: counts.into_iter().sum(),
    })
}

fn force_upgrade_region_file<R: RegionFile>(
    path: &Path,
    region: Vector2<i32>,
    config: &R::Config,
    is_entities: bool,
    is_pump: bool,
) -> Result<usize, ChunkConversionError> {
    let mut file = R::open(path, region)?;
    let mut raw_chunks = Vec::new();
    for index in 0..CHUNK_COUNT {
        if let Some(raw) = file.read_chunk(index)? {
            raw_chunks.push((index, raw));
        }
    }

    let upgraded: Result<Vec<(usize, R::Encoded)>, ChunkConversionError> = raw_chunks
        .into_par_iter()
        .map(|(index, raw)| {
            let chunk_pos = Vector2::new(
                region.x * REGION_SIZE as i32 + (index % REGION_SIZE) as i32,
                region.y * REGION_SIZE as i32 + (index / REGION_SIZE) as i32,
            );
            let payload = R::decode_chunk(raw)?;
            let out_payload = if is_entities {
                let entity_chunk = ChunkEntityData::from_bytes(&payload, chunk_pos)?;
                entity_chunk.to_bytes().map_err(|err| {
                    ChunkWritingError::IoError(std::io::Error::other(err.to_string()))
                })?
            } else if is_pump && payload.starts_with(&PUMP_CHUNK_MAGIC) {
                ChunkData::upgrade_pump_chunk_bytes(&payload, chunk_pos)
                    .map_err(ChunkReadingError::ParsingError)?
            } else {
                let chunk = ChunkData::internal_from_bytes(&payload, chunk_pos)
                    .map_err(ChunkReadingError::ParsingError)?;
                if is_pump {
                    chunk.internal_to_pump_bytes().map_err(|err| {
                        ChunkWritingError::IoError(std::io::Error::other(err.to_string()))
                    })?
                } else {
                    chunk.internal_to_bytes()
                }
            };
            let encoded = R::encode_chunk(out_payload, config)?;
            Ok((index, encoded))
        })
        .collect();
    let upgraded = upgraded?;
    let count = upgraded.len();
    for (index, chunk) in upgraded {
        file.stage_chunk(index, chunk);
    }
    if file.has_staged() {
        file.flush(true).map_err(ChunkWritingError::IoError)?;
    }
    Ok(count)
}

/// Eagerly upgrades `level.dat` and all terrain and entity chunks across every dimension in
/// `root_folder` to the current data version (matching vanilla `--forceUpgrade`).
pub fn force_upgrade_world(
    root_folder: &Path,
    anvil_config: &AnvilChunkConfig,
) -> Result<ConversionStats, ChunkConversionError> {
    use crate::world_info::{
        WorldInfoError, WorldInfoReader, WorldInfoWriter, anvil::AnvilLevelInfo,
    };

    let level_data = match AnvilLevelInfo.read_world_info(root_folder) {
        Ok(level_data) => Some(level_data),
        Err(WorldInfoError::InfoNotFound) => None,
        Err(err) => {
            return Err(ChunkConversionError::Io(std::io::Error::other(
                err.to_string(),
            )));
        }
    };

    let targets = discover_force_upgrade_targets(root_folder)?;
    let preflight: Result<Vec<()>, ChunkConversionError> = targets
        .par_iter()
        .filter(|(_, _, format, _)| *format == RegionFormat::Pump)
        .map(|(path, region, _, is_entities)| {
            preflight_force_upgrade_pump_region(path, *region, *is_entities).map_err(|source| {
                if matches!(
                    &source,
                    ChunkConversionError::IncompatibleForceUpgradeChunk { .. }
                        | ChunkConversionError::IncompatibleForceUpgradeEntityChunk { .. }
                ) {
                    source
                } else {
                    ChunkConversionError::ForceUpgradeRegion {
                        path: path.display().to_string(),
                        source: Box::new(source),
                    }
                }
            })
        })
        .collect();
    preflight.map_err(|err| ChunkConversionError::ForceUpgradePreflight(Box::new(err)))?;

    if let Some(level_data) = level_data {
        pumpkin_datafix::file_fixes::upgrade_world_layout(
            root_folder,
            level_data.world_version.id,
        )?;
        AnvilLevelInfo
            .write_world_info(&level_data, root_folder)
            .map_err(|err| ChunkConversionError::Io(std::io::Error::other(err.to_string())))?;
    }

    let targets = discover_force_upgrade_targets(root_folder)?;

    if targets.is_empty() {
        return Ok(ConversionStats::default());
    }

    let counts: Result<Vec<usize>, ChunkConversionError> = targets
        .into_par_iter()
        .map(|(path, region, format, is_entities)| match format {
            RegionFormat::Anvil => force_upgrade_region_file::<AnvilRegion>(
                &path,
                region,
                anvil_config,
                is_entities,
                false,
            ),
            RegionFormat::Linear => {
                force_upgrade_region_file::<LinearV2File>(&path, region, &(), is_entities, false)
            }
            RegionFormat::Pump => {
                force_upgrade_region_file::<PumpFile>(&path, region, &(), is_entities, true)
            }
        })
        .collect();
    let counts = counts?;

    Ok(ConversionStats {
        regions_converted: counts.iter().filter(|&&c| c > 0).count(),
        chunks_converted: counts.into_iter().sum(),
    })
}

/// Converts all region files in `folder` (such as a dimension's `region/` or `entities/` folder)
/// that are in another format into `target`, and upgrades legacy `.pump` chunks when targeting
/// `Pump`.
pub fn convert_folder(
    folder: &Path,
    target: &ChunkConfig,
    remove_source: bool,
) -> Result<ConversionStats, ChunkConversionError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ConversionStats::default());
        }
        Err(err) => return Err(ChunkConversionError::Io(err)),
    };

    let target_format = RegionFormat::from_config(target);
    let mut to_convert: Vec<(PathBuf, Vector2<i32>, RegionFormat)> = Vec::new();
    let mut to_upgrade: Vec<(PathBuf, Vector2<i32>)> = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if let Some((region, format)) = parse_region_file_name(name_str) {
            if format != target_format {
                to_convert.push((entry.path(), region, format));
            } else if format == RegionFormat::Pump {
                to_upgrade.push((entry.path(), region));
            }
        }
    }

    let mut total = ConversionStats::default();

    if !to_convert.is_empty() {
        let results: Result<Vec<usize>, ChunkConversionError> = to_convert
            .into_par_iter()
            .map(|(path, region, src_format)| {
                convert_region(&path, src_format, region, target, remove_source)
            })
            .collect();
        let counts = results?;
        total.add(ConversionStats {
            regions_converted: counts.len(),
            chunks_converted: counts.into_iter().sum(),
        });
    }

    if !to_upgrade.is_empty() {
        let results: Result<Vec<usize>, ChunkConversionError> = to_upgrade
            .into_par_iter()
            .map(|(path, region)| upgrade_pump_region(&path, region))
            .collect();
        let counts = results?;
        total.add(ConversionStats {
            regions_converted: counts.iter().filter(|&&c| c > 0).count(),
            chunks_converted: counts.into_iter().sum(),
        });
    }

    Ok(total)
}

/// Discovers all dimension folders under `root_folder` (both 26.2 `dimensions/<ns>/<name>` and
/// legacy root/`DIM-1`/`DIM1`) and converts their `region/` and `entities/` directories to
/// `target`.
pub fn convert_world(
    root_folder: &Path,
    target: &ChunkConfig,
    remove_source: bool,
) -> Result<ConversionStats, ChunkConversionError> {
    let mut total = ConversionStats::default();
    for dim_folder in discover_dimension_folders(root_folder) {
        for subfolder in ["region", "entities"] {
            let folder = dim_folder.join(subfolder);
            if folder.is_dir() {
                total.add(convert_folder(&folder, target, remove_source)?);
            }
        }
    }
    Ok(total)
}

/// Parses a format name (`"pump"`, `"anvil"`, `"mca"`, `"linear"`) into a [`ChunkConfig`].
#[must_use]
pub fn parse_chunk_config(format: &str, anvil_default: AnvilChunkConfig) -> Option<ChunkConfig> {
    match format.trim().to_ascii_lowercase().as_str() {
        "pump" | ".pump" => Some(ChunkConfig::Pump),
        "anvil" | "mca" | ".mca" => Some(ChunkConfig::Anvil(anvil_default)),
        "linear" | ".linear" => Some(ChunkConfig::Linear),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use tempfile::TempDir;

    #[test]
    fn converts_regions_across_anvil_linear_and_pump() {
        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let coords = Vector2::new(1, -2);

        let mca_path = region_dir.join(AnvilRegion::file_name(coords));
        let anvil_cfg = AnvilChunkConfig::default();
        let mut anvil = AnvilRegion::open(&mca_path, coords).unwrap();
        let payload_a = Bytes::from(vec![0xAA; 512]);
        let payload_b = Bytes::from(vec![0xBB; 1024]);
        anvil.stage_chunk(
            0,
            AnvilRegion::encode_chunk(payload_a.clone(), &anvil_cfg).unwrap(),
        );
        anvil.stage_chunk(
            511,
            AnvilRegion::encode_chunk(payload_b.clone(), &anvil_cfg).unwrap(),
        );
        anvil.flush(true).unwrap();
        drop(anvil);

        // Anvil -> Pump
        let stats = convert_folder(&region_dir, &ChunkConfig::Pump, true).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 2);
        assert!(!mca_path.exists());
        let pump_path = region_dir.join(PumpFile::file_name(coords));
        assert!(pump_path.exists());

        let pump = PumpFile::open(&pump_path, coords).unwrap();
        assert_eq!(
            PumpFile::decode_chunk(pump.read_chunk(0).unwrap().unwrap()).unwrap(),
            payload_a
        );
        assert_eq!(
            PumpFile::decode_chunk(pump.read_chunk(511).unwrap().unwrap()).unwrap(),
            payload_b
        );
        drop(pump);

        // Pump -> Linear
        let stats = convert_folder(&region_dir, &ChunkConfig::Linear, true).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 2);
        assert!(!pump_path.exists());
        let linear_path = region_dir.join(LinearV2File::file_name(coords));
        assert!(linear_path.exists());

        // Linear -> Anvil
        let stats = convert_folder(&region_dir, &ChunkConfig::Anvil(anvil_cfg), true).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 2);
        assert!(!linear_path.exists());
        assert!(mca_path.exists());

        let reopened = AnvilRegion::open(&mca_path, coords).unwrap();
        assert_eq!(
            AnvilRegion::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap(),
            payload_a
        );
        assert_eq!(
            AnvilRegion::decode_chunk(reopened.read_chunk(511).unwrap().unwrap()).unwrap(),
            payload_b
        );
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn transcodes_chunk_data_between_nbt_and_pump_binary() {
        use crate::{
            chunk::{
                ChunkHeightmaps, ChunkLight, ChunkSections,
                format::anvil::SingleChunkDataSerializer,
            },
            tick::scheduler::ChunkTickScheduler,
        };
        use pumpkin_data::{Block, chunk::ChunkStatus};
        use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
        use rustc_hash::FxHashMap;
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, AtomicU32, AtomicU64},
        };

        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region_coords = Vector2::new(0, 0);
        let chunk_pos = Vector2::new(3, 5);
        let chunk_index = 5 * REGION_SIZE + 3;

        let sections = ChunkSections::new(24, -64);
        sections.set_block_absolute_y(2, -60, 4, Block::DIAMOND_ORE.default_state.id);
        sections.set_block_absolute_y(7, 64, 9, Block::OAK_LOG.default_state.id);

        let chunk = ChunkData {
            section: sections,
            heightmap: Mutex::new(ChunkHeightmaps::default()),
            x: chunk_pos.x,
            z: chunk_pos.y,
            block_ticks: ChunkTickScheduler::default(),
            fluid_ticks: ChunkTickScheduler::default(),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: Mutex::new(FxHashMap::default()),
            light_engine: Mutex::new(ChunkLight::default()),
            light_populated: AtomicBool::new(true),
            status: ChunkStatus::Full,
            dirty: AtomicBool::new(false),
            blending_data: None,
            inhabited_time: AtomicU64::new(12345),
            custom_data: Mutex::new(NbtCompound::default()),
            sky_light_height_cache: AtomicU32::new(0),
            preserved_tags: Mutex::new(NbtCompound::default()),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        };
        chunk.set_custom_data("test_ns", "flag", NbtTag::Int(99));
        // A root tag Pumpkin does not model, like vanilla's `carving_mask`.
        let carving_mask = NbtTag::ByteArray(vec![1i8, 2, 3].into_boxed_slice());
        chunk
            .preserved_tags
            .lock()
            .unwrap()
            .put("carving_mask", carving_mask.clone());

        let mca_path = region_dir.join(AnvilRegion::file_name(region_coords));
        let anvil_cfg = AnvilChunkConfig::default();
        let mut anvil = AnvilRegion::open(&mca_path, region_coords).unwrap();
        let nbt_bytes = AnvilRegion::serialize_chunk(&chunk).unwrap();
        assert_eq!(nbt_bytes[0], 0x0A);
        anvil.stage_chunk(
            chunk_index,
            AnvilRegion::encode_chunk(nbt_bytes, &anvil_cfg).unwrap(),
        );
        anvil.flush(true).unwrap();
        drop(anvil);

        // Convert Anvil (.mca with Java NBT) -> Pump (.pump with PCHK binary)
        convert_folder(&region_dir, &ChunkConfig::Pump, true).unwrap();
        let pump_path = region_dir.join(PumpFile::file_name(region_coords));
        let pump = PumpFile::open(&pump_path, region_coords).unwrap();
        let pump_decoded =
            PumpFile::decode_chunk(pump.read_chunk(chunk_index).unwrap().unwrap()).unwrap();
        assert!(pump_decoded.starts_with(&PUMP_CHUNK_MAGIC));
        let parsed_pump = ChunkData::from_bytes(&pump_decoded, chunk_pos).unwrap();
        assert_eq!(
            parsed_pump.section.get_block_absolute_y(2, -60, 4),
            Some(Block::DIAMOND_ORE.default_state.id)
        );
        assert_eq!(
            parsed_pump.section.get_block_absolute_y(7, 64, 9),
            Some(Block::OAK_LOG.default_state.id)
        );
        assert_eq!(
            parsed_pump.get_custom_data("test_ns", "flag"),
            Some(NbtTag::Int(99))
        );
        assert_eq!(
            parsed_pump
                .preserved_tags
                .lock()
                .unwrap()
                .get("carving_mask"),
            Some(&carving_mask)
        );
        drop(pump);

        // Convert Pump (.pump with PCHK binary) -> Anvil (.mca with Java NBT)
        convert_folder(&region_dir, &ChunkConfig::Anvil(anvil_cfg), true).unwrap();
        let anvil = AnvilRegion::open(&mca_path, region_coords).unwrap();
        let anvil_decoded =
            AnvilRegion::decode_chunk(anvil.read_chunk(chunk_index).unwrap().unwrap()).unwrap();
        assert_eq!(anvil_decoded[0], 0x0A);
        let parsed_anvil = ChunkData::from_bytes(&anvil_decoded, chunk_pos).unwrap();
        assert_eq!(
            parsed_anvil.section.get_block_absolute_y(2, -60, 4),
            Some(Block::DIAMOND_ORE.default_state.id)
        );
        assert_eq!(
            parsed_anvil.section.get_block_absolute_y(7, 64, 9),
            Some(Block::OAK_LOG.default_state.id)
        );
        assert_eq!(
            parsed_anvil.get_custom_data("test_ns", "flag"),
            Some(NbtTag::Int(99))
        );
        let mut cursor = std::io::Cursor::new(anvil_decoded.as_ref());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
        assert_eq!(root.get("carving_mask"), Some(&carving_mask));
    }

    #[test]
    fn convert_to_pump_rejects_unsupported_chunk_version_and_keeps_source() {
        use crate::world_info::MINIMUM_SUPPORTED_WORLD_DATA_VERSION;
        use pumpkin_nbt::compound::NbtCompound;

        let dir = TempDir::new().unwrap();
        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region_coords = Vector2::new(0, 0);

        let mut root = NbtCompound::new();
        root.put_int("DataVersion", MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1);
        root.put_int("xPos", 0);
        root.put_int("zPos", 0);
        let old_chunk_bytes = pumpkin_nbt::Nbt::new(String::new(), root).write();

        let mca_path = region_dir.join(AnvilRegion::file_name(region_coords));
        let anvil_cfg = AnvilChunkConfig::default();
        let mut anvil = AnvilRegion::open(&mca_path, region_coords).unwrap();
        anvil.stage_chunk(
            0,
            AnvilRegion::encode_chunk(old_chunk_bytes, &anvil_cfg).unwrap(),
        );
        anvil.flush(true).unwrap();
        drop(anvil);

        let err = convert_folder(&region_dir, &ChunkConfig::Pump, true).unwrap_err();
        assert!(matches!(
            err,
            ChunkConversionError::Read(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));
        assert!(mca_path.exists());
    }

    #[test]
    fn legacy_pump_upgrade_preflight_reports_bad_chunk_without_writing() {
        let dir = TempDir::new().unwrap();
        let region_dir = dir
            .path()
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region_coords = Vector2::new(0, 0);

        // A legacy header with no body cannot be decoded.
        let mut truncated = Vec::new();
        truncated.extend_from_slice(&PUMP_CHUNK_MAGIC);
        truncated.push(2);

        let pump_path = region_dir.join(PumpFile::file_name(region_coords));
        let mut pump = PumpFile::open(&pump_path, region_coords).unwrap();
        pump.stage_chunk(0, PumpFile::encode_chunk(truncated.into(), &()).unwrap());
        pump.flush(true).unwrap();
        drop(pump);
        let before = std::fs::read(&pump_path).unwrap();

        let err = upgrade_pump_world(dir.path()).unwrap_err();
        assert!(matches!(
            err,
            ChunkConversionError::LegacyUpgradePreflight(_)
        ));
        assert_eq!(std::fs::read(&pump_path).unwrap(), before);
    }

    #[test]
    fn force_upgrade_target_discovery_propagates_region_directory_errors() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("region"), b"not a directory").unwrap();

        assert!(matches!(
            discover_force_upgrade_targets(dir.path()),
            Err(ChunkConversionError::Io(_))
        ));
    }

    #[test]
    fn force_upgrade_preflights_pump_geometry_before_world_mutation() {
        use crate::world_info::{LevelData, WorldInfoWriter, anvil::AnvilLevelInfo};
        use pumpkin_nbt::{
            nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag_to_bytes},
            tag::NbtTag,
        };
        use pumpkin_util::world_seed::Seed;
        use std::fs::File;

        let dir = TempDir::new().unwrap();
        AnvilLevelInfo
            .write_world_info(&LevelData::default(Seed(42)), dir.path())
            .unwrap();

        let level_dat_path = dir.path().join("level.dat");
        let mut level_dat = read_gzip_compound_tag(File::open(&level_dat_path).unwrap()).unwrap();
        let Some(NbtTag::Compound(data)) = level_dat.child_tags.get_mut("Data") else {
            panic!("level.dat has no Data compound");
        };
        let Some(NbtTag::Compound(version)) = data.child_tags.get_mut("Version") else {
            panic!("level.dat has no Version compound");
        };
        version.put_int(
            "Id",
            pumpkin_datafix::file_fixes::WORLD_LAYOUT_MIGRATION_VERSION - 1,
        );
        std::fs::write(
            &level_dat_path,
            write_gzip_compound_tag_to_bytes(level_dat).unwrap(),
        )
        .unwrap();
        let level_dat_before = std::fs::read(&level_dat_path).unwrap();

        let region_dir = dir.path().join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region = Vector2::new(0, 0);
        let pump_path = region_dir.join(PumpFile::file_name(region));
        let chunk = ChunkData::empty(0, 0);
        let mut invalid_payload = chunk.internal_to_pump_bytes().unwrap().to_vec();
        invalid_payload[17..21].copy_from_slice(&(-63i32).to_be_bytes());
        let mut pump = PumpFile::open(&pump_path, region).unwrap();
        pump.stage_chunk(
            0,
            PumpFile::encode_chunk(invalid_payload.into(), &()).unwrap(),
        );
        pump.flush(true).unwrap();
        drop(pump);
        let region_before = std::fs::read(&pump_path).unwrap();

        let valid_region = Vector2::new(1, 0);
        let valid_path = region_dir.join(PumpFile::file_name(valid_region));
        let valid_chunk = ChunkData::empty(32, 0);
        let mut valid_pump = PumpFile::open(&valid_path, valid_region).unwrap();
        valid_pump.stage_chunk(
            0,
            PumpFile::encode_chunk(valid_chunk.internal_to_pump_bytes().unwrap(), &()).unwrap(),
        );
        valid_pump.flush(true).unwrap();
        drop(valid_pump);
        let valid_region_before = std::fs::read(&valid_path).unwrap();

        let err = force_upgrade_world(dir.path(), &AnvilChunkConfig::default()).unwrap_err();
        assert!(matches!(
            err,
            ChunkConversionError::ForceUpgradePreflight(_)
        ));
        let message = err.to_string();
        assert!(message.contains(&pump_path.display().to_string()));
        assert!(message.contains("Chunk (0, 0)"));
        assert!(message.contains("No world files were modified"));
        assert_eq!(std::fs::read(&level_dat_path).unwrap(), level_dat_before);
        assert_eq!(std::fs::read(&pump_path).unwrap(), region_before);
        assert_eq!(std::fs::read(&valid_path).unwrap(), valid_region_before);
        assert!(
            !dir.path()
                .join("dimensions/minecraft/overworld/region")
                .exists()
        );
    }

    #[test]
    fn upgrades_legacy_pchk_v2_chunks_to_v4() {
        use crate::chunk::{
            format::anvil::WORLD_DATA_VERSION,
            palette::{BiomePalette, BlockPalette},
        };
        use bytes::BufMut;
        use pumpkin_data::{Block, biome::Biome, fluid::Fluid};

        let dir = TempDir::new().unwrap();
        let region_dir = dir
            .path()
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let region_coords = Vector2::new(0, 0);
        let chunk_pos = Vector2::new(1, 2);
        let chunk_index = 2 * REGION_SIZE + 1;

        let mut legacy_payload = Vec::new();
        legacy_payload.extend_from_slice(&PUMP_CHUNK_MAGIC);
        legacy_payload.put_u8(2); // PCHK v2
        legacy_payload.put_i32(WORLD_DATA_VERSION);
        legacy_payload.put_i32(chunk_pos.x);
        legacy_payload.put_i32(chunk_pos.y);
        legacy_payload.put_i32(-64);
        legacy_payload.put_u8(9); // Full
        legacy_payload.put_u8(1); // LIGHT_CORRECT
        legacy_payload.put_u64(42);
        legacy_payload.put_u16(1); // 1 section
        let mut blocks = BlockPalette::default();
        blocks.set(3, 4, 5, Block::OAK_LOG.default_state.id);
        blocks.write_pump_binary(&mut legacy_payload);
        let biomes = BiomePalette::Homogeneous(Biome::DESERT.id);
        biomes.write_pump_binary(&mut legacy_payload);
        legacy_payload.put_u8(1 << 3); // uniform sky light
        legacy_payload.put_u8(15);
        // 1 block tick
        legacy_payload.put_u32(1);
        legacy_payload.put_i32(19);
        legacy_payload.put_i32(-60);
        legacy_payload.put_i32(37);
        legacy_payload.put_u8(10);
        legacy_payload.put_i8(0);
        legacy_payload.put_u16(Block::REDSTONE_TORCH.id.as_u16());
        // 1 fluid tick
        legacy_payload.put_u32(1);
        legacy_payload.put_i32(18);
        legacy_payload.put_i32(-60);
        legacy_payload.put_i32(36);
        legacy_payload.put_u8(5);
        legacy_payload.put_i8(0);
        legacy_payload.put_u16(Fluid::WATER.id);
        // 0 block entities
        legacy_payload.put_u32(0);

        let pump_path = region_dir.join(PumpFile::file_name(region_coords));
        let mut pump = PumpFile::open(&pump_path, region_coords).unwrap();
        pump.stage_chunk(
            chunk_index,
            PumpFile::encode_chunk(legacy_payload.into(), &()).unwrap(),
        );
        pump.flush(true).unwrap();
        drop(pump);

        let stats = upgrade_pump_world(dir.path()).unwrap();
        assert_eq!(stats.regions_converted, 1);
        assert_eq!(stats.chunks_converted, 1);

        let reopened = PumpFile::open(&pump_path, region_coords).unwrap();
        let upgraded_raw =
            PumpFile::decode_chunk(reopened.read_chunk(chunk_index).unwrap().unwrap()).unwrap();
        assert_eq!(&upgraded_raw[..4], &PUMP_CHUNK_MAGIC);
        assert_eq!(upgraded_raw[4], PUMP_CHUNK_VERSION);

        let parsed = ChunkData::internal_from_pump_bytes(&upgraded_raw, chunk_pos).unwrap();
        assert_eq!(
            parsed.section.get_block_absolute_y(3, -60, 5),
            Some(Block::OAK_LOG.default_state.id)
        );
        assert_eq!(
            parsed.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(Biome::DESERT.id)
        );
        assert_eq!(parsed.block_ticks.to_vec().len(), 1);
        assert_eq!(parsed.fluid_ticks.to_vec().len(), 1);
        drop(reopened);

        // Second run is a no-op.
        let second = upgrade_pump_world(dir.path()).unwrap();
        assert_eq!(second, ConversionStats::default());
    }
}
