use rustc_hash::{FxHashMap, FxHashSet};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tracing::{info, warn};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use pumpkin_data::poi_type::PoiType;
use pumpkin_data::tag::{PointOfInterestType, Taggable};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

mod record;
mod section_pos;

pub use record::{Occupancy, PoiRecord};
pub use section_pos::SectionPos;

/// POI type identifier for nether portals
pub const POI_TYPE_NETHER_PORTAL: &str = "minecraft:nether_portal";

/// MCA format constants
const SECTOR_SIZE: usize = 4096;
const REGION_SIZE: usize = 32;
const CHUNK_COUNT: usize = REGION_SIZE * REGION_SIZE;
const HEADER_SIZE: usize = SECTOR_SIZE * 2; // Location table + timestamp table

/// Compression type for MCA format
const COMPRESSION_ZLIB: u8 = 2;

const DATA_VERSION: i32 = pumpkin_data::game_version::WORLD_VERSION;

/// A single Point of Interest entry (serializable)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoiEntry {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    #[serde(rename = "type")]
    pub poi_type: String,
    pub free_tickets: i32,
    #[serde(skip)]
    parsed_type: Option<PoiType>,
}

impl PoiEntry {
    #[must_use]
    pub fn new_portal(pos: BlockPos) -> Self {
        Self {
            x: pos.0.x,
            y: pos.0.y,
            z: pos.0.z,
            poi_type: POI_TYPE_NETHER_PORTAL.to_string(),
            free_tickets: 0,
            parsed_type: PoiType::from_name(POI_TYPE_NETHER_PORTAL),
        }
    }

    #[must_use]
    pub const fn pos(&self) -> BlockPos {
        BlockPos(Vector3::new(self.x, self.y, self.z))
    }

    #[inline]
    fn resolved_type(&self) -> Option<PoiType> {
        self.parsed_type
            .or_else(|| PoiType::from_name(&self.poi_type))
    }
}

/// POI section data (serializable) - vanilla format
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PoiSectionData {
    #[serde(default)]
    pub valid: i8,
    #[serde(default)]
    pub records: Vec<PoiEntry>,
}

/// POI chunk data (serializable) - vanilla format
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PoiChunkData {
    pub data_version: i32,
    /// Sections keyed by Y section coordinate (e.g., "-1", "0", "1", "4")
    pub sections: FxHashMap<String, PoiSectionData>,
}

/// POI data for a single region (32x32 chunks) using MCA format
#[derive(Debug, Default)]
pub struct PoiRegion {
    /// Entries indexed by section, then by block position
    sections: FxHashMap<SectionPos, FxHashMap<(i32, i32, i32), PoiEntry>>,
    /// Non-empty section positions indexed by chunk `(chunk_x, chunk_z)` for O(local) radius scans.
    chunk_sections: FxHashMap<(i32, i32), Vec<SectionPos>>,
    /// Set on load when the file holds chunk columns outside its own region, so range
    /// queries scan every section instead of the per-column index.
    has_foreign_columns: bool,
    /// An in-memory stand-in for a region whose file exists but failed to read.
    /// It is never saved; its changes are merged into the region once a read succeeds.
    load_failed: bool,
    /// Positions removed from a stand-in, re-applied to the region once it reads.
    pending_removals: FxHashSet<(i32, i32, i32)>,
    /// Sections rescanned on a stand-in; once the region reads, their known-type entries
    /// match the scan exactly, so ones the scan did not find are removed.
    refreshed_sections: FxHashSet<SectionPos>,
    /// Track which chunks are dirty
    dirty_chunks: rustc_hash::FxHashSet<(i32, i32)>,
    dirty: bool,
}

impl PoiRegion {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    const fn pos_key(pos: &BlockPos) -> (i32, i32, i32) {
        (pos.0.x, pos.0.y, pos.0.z)
    }

    /// Get chunk index in MCA file (0-1023)
    const fn chunk_index(chunk_x: i32, chunk_z: i32) -> usize {
        let local_x = chunk_x & 31;
        let local_z = chunk_z & 31;
        ((local_z << 5) | local_x) as usize
    }

    fn mark_dirty(&mut self, chunk_x: i32, chunk_z: i32) {
        self.dirty_chunks.insert((chunk_x, chunk_z));
        self.dirty = true;
    }

    fn section_entries(
        &self,
        section: SectionPos,
    ) -> Option<&FxHashMap<(i32, i32, i32), PoiEntry>> {
        self.sections.get(&section)
    }

    fn entry_at(&self, pos: &BlockPos) -> Option<&PoiEntry> {
        self.section_entries(SectionPos::of(pos))?
            .get(&Self::pos_key(pos))
    }

    fn entry_at_mut(&mut self, pos: &BlockPos) -> Option<&mut PoiEntry> {
        let section = SectionPos::of(pos);
        let key = Self::pos_key(pos);
        if !self.sections.get(&section)?.contains_key(&key) {
            return None;
        }
        self.mark_dirty(pos.0.x >> 4, pos.0.z >> 4);
        self.sections.get_mut(&section)?.get_mut(&key)
    }

    pub fn add(&mut self, entry: PoiEntry) -> Option<PoiEntry> {
        self.mark_dirty(entry.x >> 4, entry.z >> 4);
        let section = SectionPos::of(&entry.pos());
        let key = (entry.x, entry.y, entry.z);
        self.pending_removals.remove(&key);
        let entries = self.sections.entry(section).or_insert_with(|| {
            self.chunk_sections
                .entry((section.x, section.z))
                .or_default()
                .push(section);
            FxHashMap::default()
        });
        entries.insert(key, entry)
    }

    pub fn remove(&mut self, pos: &BlockPos) -> Option<PoiEntry> {
        let section = SectionPos::of(pos);
        let key = Self::pos_key(pos);
        if self.load_failed {
            // An unsaved change even when the stand-in had no entry here.
            self.pending_removals.insert(key);
            self.mark_dirty(pos.0.x >> 4, pos.0.z >> 4);
        }
        let removed = self
            .sections
            .get_mut(&section)
            .and_then(|entries| entries.remove(&key));
        if removed.is_some() {
            self.mark_dirty(pos.0.x >> 4, pos.0.z >> 4);
            if self.sections.get(&section).is_some_and(FxHashMap::is_empty) {
                self.sections.remove(&section);
                if let Some(list) = self.chunk_sections.get_mut(&(section.x, section.z)) {
                    list.retain(|&s| s != section);
                    if list.is_empty() {
                        self.chunk_sections.remove(&(section.x, section.z));
                    }
                }
            }
        }
        removed
    }

    #[must_use]
    pub fn get_all(&self) -> Vec<&PoiEntry> {
        self.sections
            .values()
            .flat_map(|entries| entries.values())
            .collect()
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_clean(&mut self) {
        self.dirty = false;
        self.dirty_chunks.clear();
    }

    /// Group entries by chunk, then create chunk NBT data
    fn get_chunk_data(&self, chunk_x: i32, chunk_z: i32) -> Option<PoiChunkData> {
        let mut sections: FxHashMap<String, PoiSectionData> = FxHashMap::default();

        for (section_pos, entries) in &self.sections {
            if section_pos.x != chunk_x || section_pos.z != chunk_z {
                continue;
            }

            let section_key = section_pos.y.to_string();
            let section = sections
                .entry(section_key)
                .or_insert_with(|| PoiSectionData {
                    valid: 1,
                    records: Vec::new(),
                });
            section.records.extend(entries.values().cloned());
        }

        if sections.is_empty() {
            None
        } else {
            Some(PoiChunkData {
                data_version: DATA_VERSION,
                sections,
            })
        }
    }

    /// Compress chunk data to bytes
    fn compress_chunk_data(chunk_data: &PoiChunkData) -> std::io::Result<Vec<u8>> {
        let mut root = pumpkin_nbt::compound::NbtCompound::new();
        root.put_int("DataVersion", chunk_data.data_version);

        let mut sections_comp = pumpkin_nbt::compound::NbtCompound::new();
        for (sec_key, sec_data) in &chunk_data.sections {
            let mut sec_comp = pumpkin_nbt::compound::NbtCompound::new();
            sec_comp.put_byte("Valid", sec_data.valid);
            let mut rec_list = Vec::new();
            for rec in &sec_data.records {
                let mut rec_comp = pumpkin_nbt::compound::NbtCompound::new();
                rec_comp.put_int("x", rec.x);
                rec_comp.put_int("y", rec.y);
                rec_comp.put_int("z", rec.z);
                rec_comp.put_string("type", rec.poi_type.clone());
                rec_comp.put_int("free_tickets", rec.free_tickets);
                rec_list.push(pumpkin_nbt::tag::NbtTag::Compound(rec_comp));
            }
            sec_comp.put_list("Records", rec_list);
            sections_comp.put_compound(sec_key, sec_comp);
        }
        root.put_compound("Sections", sections_comp);

        let uncompressed = pumpkin_nbt::Nbt::from(root).write();
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&uncompressed)?;
        encoder.finish()
    }

    /// Decompress chunk data from bytes
    fn decompress_chunk_data(compressed: &[u8]) -> std::io::Result<PoiChunkData> {
        let mut decoder = ZlibDecoder::new(compressed);
        let mut uncompressed = Vec::new();
        decoder.read_to_end(&mut uncompressed)?;

        let mut cursor = Cursor::new(uncompressed);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        let nbt = pumpkin_nbt::Nbt::read(&mut reader)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;

        let data_version = nbt.get_int("DataVersion").unwrap_or(DATA_VERSION);
        let mut sections = FxHashMap::default();

        if let Some(sec_tag) = nbt.get_compound("Sections") {
            for (sec_key, tag) in &sec_tag.child_tags {
                if let pumpkin_nbt::tag::NbtTag::Compound(sec_comp) = tag {
                    let valid = sec_comp.get_byte("Valid").unwrap_or(1);
                    let mut records = Vec::new();
                    if let Some(pumpkin_nbt::tag::NbtTag::List(rec_list)) = sec_comp.get("Records")
                    {
                        for rec_t in rec_list {
                            if let pumpkin_nbt::tag::NbtTag::Compound(rc) = rec_t {
                                let poi_type = rc
                                    .get_string("type")
                                    .unwrap_or(POI_TYPE_NETHER_PORTAL)
                                    .to_string();
                                let parsed_type = PoiType::from_name(&poi_type);
                                records.push(PoiEntry {
                                    x: rc.get_int("x").unwrap_or(0),
                                    y: rc.get_int("y").unwrap_or(0),
                                    z: rc.get_int("z").unwrap_or(0),
                                    poi_type,
                                    free_tickets: rc.get_int("free_tickets").unwrap_or(0),
                                    parsed_type,
                                });
                            }
                        }
                    }
                    sections.insert(sec_key.to_string(), PoiSectionData { valid, records });
                }
            }
        }

        Ok(PoiChunkData {
            data_version,
            sections,
        })
    }

    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        if !self.dirty {
            return Ok(());
        }

        if self.sections.values().all(FxHashMap::is_empty) {
            // Don't save empty regions, delete the file if it exists
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            self.dirty = false;
            self.dirty_chunks.clear();
            return Ok(());
        }

        // Build all chunk data
        let mut chunk_data_map: FxHashMap<usize, Vec<u8>> = FxHashMap::default();

        // Collect all unique chunks that have entries
        let mut chunks_with_data: rustc_hash::FxHashSet<(i32, i32)> =
            rustc_hash::FxHashSet::default();
        for section in self.sections.keys() {
            chunks_with_data.insert((section.x, section.z));
        }

        for (chunk_x, chunk_z) in &chunks_with_data {
            if let Some(chunk_data) = self.get_chunk_data(*chunk_x, *chunk_z) {
                let compressed = Self::compress_chunk_data(&chunk_data)?;
                let index = Self::chunk_index(*chunk_x, *chunk_z);
                chunk_data_map.insert(index, compressed);
            }
        }

        // Build MCA file
        let mut location_table = [0u32; CHUNK_COUNT];
        let mut timestamp_table = [0u32; CHUNK_COUNT];
        let mut sector_data: Vec<Vec<u8>> = Vec::new();

        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32);

        // Start after header (2 sectors)
        let mut current_sector: u32 = 2;

        for index in 0..CHUNK_COUNT {
            if let Some(compressed) = chunk_data_map.get(&index) {
                // Calculate sector count needed
                let data_len = compressed.len() + 5; // 4 bytes length + 1 byte compression + data
                let sector_count = data_len.div_ceil(SECTOR_SIZE) as u32;

                // Build padded sector data
                let mut padded = Vec::with_capacity(sector_count as usize * SECTOR_SIZE);
                let length = (compressed.len() + 1) as u32; // +1 for compression byte
                padded.extend_from_slice(&length.to_be_bytes());
                padded.push(COMPRESSION_ZLIB);
                padded.extend_from_slice(compressed);
                // Pad to sector boundary
                padded.resize(sector_count as usize * SECTOR_SIZE, 0);

                location_table[index] = (current_sector << 8) | sector_count;
                timestamp_table[index] = timestamp;
                sector_data.push(padded);

                current_sector += sector_count;
            }
        }

        // Write file
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let mut file = std::fs::File::create(path)?;

        // Write location table
        for loc in &location_table {
            file.write_all(&loc.to_be_bytes())?;
        }

        // Write timestamp table
        for ts in &timestamp_table {
            file.write_all(&ts.to_be_bytes())?;
        }

        // Write chunk data
        for data in &sector_data {
            file.write_all(data)?;
        }

        self.dirty = false;
        self.dirty_chunks.clear();
        Ok(())
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        if !path.exists() {
            return Ok(Self::new());
        }

        let file_data = std::fs::read(path)?;
        if file_data.len() < HEADER_SIZE {
            return Ok(Self::new());
        }

        let mut region = Self::new();

        // Parse location table
        for index in 0..CHUNK_COUNT {
            let offset = index * 4;
            let location = u32::from_be_bytes([
                file_data[offset],
                file_data[offset + 1],
                file_data[offset + 2],
                file_data[offset + 3],
            ]);

            let sector_offset = (location >> 8) as usize;
            let sector_count = (location & 0xFF) as usize;

            if sector_offset == 0 || sector_count == 0 {
                continue;
            }

            let byte_offset = sector_offset * SECTOR_SIZE;
            let byte_end = byte_offset + sector_count * SECTOR_SIZE;

            if byte_end > file_data.len() {
                continue;
            }

            // Read chunk data
            let chunk_bytes = &file_data[byte_offset..byte_end];
            if chunk_bytes.len() < 5 {
                continue;
            }

            let length = u32::from_be_bytes([
                chunk_bytes[0],
                chunk_bytes[1],
                chunk_bytes[2],
                chunk_bytes[3],
            ]) as usize;
            let compression = chunk_bytes[4];

            if compression != COMPRESSION_ZLIB || length < 1 || length > chunk_bytes.len() - 4 {
                continue;
            }

            let compressed = &chunk_bytes[5..5 + length - 1];

            match Self::decompress_chunk_data(compressed) {
                Ok(chunk_data) => {
                    for (_section_key, section) in chunk_data.sections {
                        for entry in section.records {
                            let section_pos = SectionPos::of(&entry.pos());
                            let key = (entry.x, entry.y, entry.z);
                            region
                                .sections
                                .entry(section_pos)
                                .or_insert_with(|| {
                                    region
                                        .chunk_sections
                                        .entry((section_pos.x, section_pos.z))
                                        .or_default()
                                        .push(section_pos);
                                    FxHashMap::default()
                                })
                                .insert(key, entry);
                        }
                    }
                }
                Err(e) => {
                    warn!("Failed to parse POI chunk at index {index}: {e}");
                }
            }
        }

        region.dirty = false;
        Ok(region)
    }
}

fn poi_type_string(poi_type: PoiType) -> String {
    format!("minecraft:{}", poi_type.name())
}

fn typed_record(entry: &PoiEntry) -> Option<PoiRecord> {
    Some(PoiRecord {
        pos: entry.pos(),
        poi_type: entry.resolved_type()?,
        free_tickets: entry.free_tickets,
    })
}

fn is_occupied_village(entry: &PoiEntry) -> bool {
    typed_record(entry).is_some_and(|record| {
        record
            .poi_type
            .has_tag(&PointOfInterestType::MINECRAFT_VILLAGE)
            && record.is_occupied()
    })
}

fn section_is_village_center(entries: &FxHashMap<(i32, i32, i32), PoiEntry>) -> bool {
    entries.values().any(is_occupied_village)
}

fn distance_sq(center: BlockPos, pos: BlockPos) -> i64 {
    let dx = i64::from(pos.0.x) - i64::from(center.0.x);
    let dy = i64::from(pos.0.y) - i64::from(center.0.y);
    let dz = i64::from(pos.0.z) - i64::from(center.0.z);
    dx * dx + dy * dy + dz * dz
}

fn sort_records(records: &mut [PoiRecord], center: BlockPos) {
    records.sort_unstable_by_key(|record| {
        (
            distance_sq(center, record.pos),
            record.pos.0.x,
            record.pos.0.y,
            record.pos.0.z,
        )
    });
}

const POI_TYPE_SLOTS: usize = 32;

/// How long to wait before reading a region file again after a read failed.
const POI_READ_RETRY: Duration = Duration::from_secs(10);

/// Region-based POI storage using MCA format
pub struct PoiStorage {
    /// Path to the poi folder
    folder: PathBuf,
    /// Loaded regions, keyed by (`region_x`, `region_z`)
    regions: FxHashMap<(i32, i32), PoiRegion>,
    /// Loaded sections currently containing at least one occupied village POI.
    village_centers: FxHashSet<SectionPos>,
    /// Cached Manhattan distance from a section to the nearest occupied village center.
    village_distance_cache: FxHashMap<SectionPos, i32>,
    /// Earliest time to retry reading each region whose file failed to read.
    failed_reads: FxHashMap<(i32, i32), Instant>,
    /// Cached per-type counts across loaded regions, maintained incrementally in O(1).
    total_by_type: [usize; POI_TYPE_SLOTS],
    has_space_by_type: [usize; POI_TYPE_SLOTS],
    occupied_by_type: [usize; POI_TYPE_SLOTS],
}

impl PoiStorage {
    #[must_use]
    pub fn new(poi_folder: PathBuf) -> Self {
        Self {
            folder: poi_folder,
            regions: FxHashMap::default(),
            village_centers: FxHashSet::default(),
            village_distance_cache: FxHashMap::default(),
            failed_reads: FxHashMap::default(),
            total_by_type: [0; POI_TYPE_SLOTS],
            has_space_by_type: [0; POI_TYPE_SLOTS],
            occupied_by_type: [0; POI_TYPE_SLOTS],
        }
    }

    fn count_entry_add(&mut self, entry: &PoiEntry) {
        if let Some(record) = typed_record(entry) {
            let idx = usize::from(record.poi_type.id());
            if idx < POI_TYPE_SLOTS {
                self.total_by_type[idx] += 1;
                if record.has_space() {
                    self.has_space_by_type[idx] += 1;
                }
                if record.is_occupied() {
                    self.occupied_by_type[idx] += 1;
                }
            }
        }
    }

    fn count_entry_remove(&mut self, entry: &PoiEntry) {
        if let Some(record) = typed_record(entry) {
            let idx = usize::from(record.poi_type.id());
            if idx < POI_TYPE_SLOTS {
                self.total_by_type[idx] = self.total_by_type[idx].saturating_sub(1);
                if record.has_space() {
                    self.has_space_by_type[idx] = self.has_space_by_type[idx].saturating_sub(1);
                }
                if record.is_occupied() {
                    self.occupied_by_type[idx] = self.occupied_by_type[idx].saturating_sub(1);
                }
            }
        }
    }

    fn has_any_for_occupancy(&self, occupancy: Occupancy) -> bool {
        let counts = match occupancy {
            Occupancy::Any => &self.total_by_type,
            Occupancy::HasSpace => &self.has_space_by_type,
            Occupancy::IsOccupied => &self.occupied_by_type,
        };
        counts.iter().any(|&count| count > 0)
    }

    const fn region_coords(pos: &BlockPos) -> (i32, i32) {
        let chunk_x = pos.0.x >> 4;
        let chunk_z = pos.0.z >> 4;
        (chunk_x >> 5, chunk_z >> 5)
    }

    fn region_path(&self, rx: i32, rz: i32) -> PathBuf {
        self.folder.join(format!("r.{rx}.{rz}.mca"))
    }

    fn ensure_region_loaded(&mut self, rx: i32, rz: i32) {
        if self
            .regions
            .get(&(rx, rz))
            .is_some_and(|region| !region.load_failed)
        {
            return;
        }
        let now = Instant::now();
        if self
            .failed_reads
            .get(&(rx, rz))
            .is_some_and(|&retry_at| now < retry_at)
        {
            return;
        }
        let path = self.region_path(rx, rz);
        let mut region = match PoiRegion::load(&path) {
            Ok(region) => region,
            Err(e) if path.exists() => {
                // Only a missing file means an empty region. A failed read stays retryable,
                // after an interval so repeated queries don't repeat the failing I/O.
                warn!("Failed to load POI region {}: {}", path.display(), e);
                self.failed_reads.insert((rx, rz), now + POI_READ_RETRY);
                return;
            }
            Err(_) => PoiRegion::new(),
        };
        self.failed_reads.remove(&(rx, rz));
        // The read now succeeded: replay changes accepted while the file was unreadable.
        if let Some(stand_in) = self.regions.remove(&(rx, rz)) {
            for (&section, entries) in &stand_in.sections {
                for entry in entries.values() {
                    self.count_entry_remove(entry);
                }
                if self.village_centers.remove(&section) {
                    self.village_distance_cache.clear();
                }
            }
            for &section in &stand_in.refreshed_sections {
                let scanned = stand_in.sections.get(&section);
                let stale: Vec<(i32, i32, i32)> = region
                    .section_entries(section)
                    .map(|entries| {
                        entries
                            .iter()
                            .filter(|(key, entry)| {
                                PoiType::from_name(&entry.poi_type).is_some()
                                    && !scanned.is_some_and(|found| found.contains_key(key))
                            })
                            .map(|(key, _)| *key)
                            .collect()
                    })
                    .unwrap_or_default();
                for (x, y, z) in stale {
                    region.remove(&BlockPos(Vector3::new(x, y, z)));
                }
            }
            for &(x, y, z) in &stand_in.pending_removals {
                region.remove(&BlockPos(Vector3::new(x, y, z)));
            }
            for entries in stand_in.sections.into_values() {
                for entry in entries.into_values() {
                    // A same-type entry on disk keeps its saved tickets; the stand-in only
                    // knew the type, from a scan made while the file was unreadable.
                    let on_disk = region.entry_at(&entry.pos());
                    if on_disk.is_some_and(|disk| disk.resolved_type() == entry.resolved_type()) {
                        continue;
                    }
                    region.add(entry);
                }
            }
        }
        region.has_foreign_columns = region
            .chunk_sections
            .keys()
            .any(|&(cx, cz)| (cx >> 5) != rx || (cz >> 5) != rz);
        let mut added_center = false;
        for (&section, entries) in &region.sections {
            if (section.x >> 5) == rx
                && (section.z >> 5) == rz
                && section_is_village_center(entries)
                && self.village_centers.insert(section)
            {
                added_center = true;
            }
            for entry in entries.values() {
                self.count_entry_add(entry);
            }
        }
        if added_center {
            self.village_distance_cache.clear();
        }
        self.regions.insert((rx, rz), region);
    }

    /// Loaded from its file (or known missing), not a stand-in for an unreadable file.
    fn is_region_readable(&self, rx: i32, rz: i32) -> bool {
        self.regions
            .get(&(rx, rz))
            .is_some_and(|region| !region.load_failed)
    }

    fn get_or_load_region(&mut self, rx: i32, rz: i32) -> &mut PoiRegion {
        self.ensure_region_loaded(rx, rz);
        // A region whose file failed to read gets an in-memory stand-in that is never saved.
        self.regions.entry((rx, rz)).or_insert_with(|| PoiRegion {
            load_failed: true,
            ..PoiRegion::default()
        })
    }

    fn update_village_center(&mut self, section: SectionPos) {
        let is_center = self
            .regions
            .get(&(section.x >> 5, section.z >> 5))
            .and_then(|region| region.section_entries(section))
            .is_some_and(section_is_village_center);
        let changed = if is_center {
            self.village_centers.insert(section)
        } else {
            self.village_centers.remove(&section)
        };
        if changed {
            self.village_distance_cache.clear();
        }
    }

    /// Updates `village_centers` after one entry in `section` changed. Only a change that may
    /// remove the section's last occupied village POI needs a scan of the section.
    fn village_entry_changed(&mut self, section: SectionPos, was_center: bool, is_center: bool) {
        if is_center {
            if self.village_centers.insert(section) {
                self.village_distance_cache.clear();
            }
        } else if was_center {
            self.update_village_center(section);
        }
    }

    /// The entry at `pos` counts toward its section being a village center.
    fn is_center_entry(&self, pos: &BlockPos) -> bool {
        let (rx, rz) = Self::region_coords(pos);
        self.regions
            .get(&(rx, rz))
            .and_then(|region| region.entry_at(pos))
            .is_some_and(is_occupied_village)
    }

    /// With `partial`, regions that are not loaded are skipped and stand-ins for unreadable
    /// regions are read. Without it, either one makes the result `None`.
    fn records_in_square_loaded(
        &self,
        predicate: &dyn Fn(PoiType) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
        partial: bool,
    ) -> Option<Vec<PoiRecord>> {
        let min_x = center.0.x - radius;
        let max_x = center.0.x + radius;
        let min_z = center.0.z - radius;
        let max_z = center.0.z + radius;
        let min_section_x = min_x >> 4;
        let max_section_x = max_x >> 4;
        let min_section_z = min_z >> 4;
        let max_section_z = max_z >> 4;

        let min_rx = min_section_x >> 5;
        let max_rx = max_section_x >> 5;
        let min_rz = min_section_z >> 5;
        let max_rz = max_section_z >> 5;
        for rx in min_rx..=max_rx {
            for rz in min_rz..=max_rz {
                if !partial && !self.is_region_readable(rx, rz) {
                    return None;
                }
            }
        }
        if !self.has_any_for_occupancy(occupancy) {
            return Some(Vec::new());
        }

        let mut records = Vec::new();
        let mut collect_entries = |entries: &FxHashMap<(i32, i32, i32), PoiEntry>| {
            for entry in entries.values() {
                if entry.x < min_x || entry.x > max_x || entry.z < min_z || entry.z > max_z {
                    continue;
                }
                let Some(record) = typed_record(entry) else {
                    continue;
                };
                if predicate(record.poi_type) && occupancy.test(&record) {
                    records.push(record);
                }
            }
        };
        for rx in min_rx..=max_rx {
            for rz in min_rz..=max_rz {
                let Some(region) = self.regions.get(&(rx, rz)) else {
                    continue;
                };
                if region.sections.is_empty() {
                    continue;
                }
                let cx0 = min_section_x.max(rx << 5);
                let cx1 = max_section_x.min((rx << 5) + 31);
                let cz0 = min_section_z.max(rz << 5);
                let cz1 = max_section_z.min((rz << 5) + 31);
                let chunk_area = usize::try_from((cx1 - cx0 + 1).max(0)).unwrap_or(0)
                    * usize::try_from((cz1 - cz0 + 1).max(0)).unwrap_or(0);
                if !region.has_foreign_columns && chunk_area <= region.chunk_sections.len() {
                    for cx in cx0..=cx1 {
                        for cz in cz0..=cz1 {
                            if let Some(secs) = region.chunk_sections.get(&(cx, cz)) {
                                for &sec in secs {
                                    if let Some(entries) = region.sections.get(&sec) {
                                        collect_entries(entries);
                                    }
                                }
                            }
                        }
                    }
                } else {
                    for (section, entries) in &region.sections {
                        if section.x < min_section_x
                            || section.x > max_section_x
                            || section.z < min_section_z
                            || section.z > max_section_z
                        {
                            continue;
                        }
                        collect_entries(entries);
                    }
                }
            }
        }
        Some(records)
    }

    fn records_in_square(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        if let Some(records) =
            self.records_in_square_loaded(predicate, center, radius, occupancy, false)
        {
            return records;
        }
        let min_rx = ((center.0.x - radius) >> 4) >> 5;
        let max_rx = ((center.0.x + radius) >> 4) >> 5;
        let min_rz = ((center.0.z - radius) >> 4) >> 5;
        let max_rz = ((center.0.z + radius) >> 4) >> 5;
        for rx in min_rx..=max_rx {
            for rz in min_rz..=max_rz {
                self.ensure_region_loaded(rx, rz);
            }
        }
        // Regions that still fail to read are skipped; the next query retries them.
        self.records_in_square_loaded(predicate, center, radius, occupancy, true)
            .unwrap_or_default()
    }

    pub fn add(&mut self, pos: BlockPos, poi_type: &str) {
        self.add_with_free_tickets(pos, poi_type, 0);
    }

    pub fn add_with_free_tickets(&mut self, pos: BlockPos, poi_type: &str, free_tickets: i32) {
        let (rx, rz) = Self::region_coords(&pos);
        let parsed_type = PoiType::from_name(poi_type);
        let entry = PoiEntry {
            x: pos.0.x,
            y: pos.0.y,
            z: pos.0.z,
            poi_type: poi_type.to_string(),
            free_tickets,
            parsed_type,
        };
        let prev = {
            let region = self.get_or_load_region(rx, rz);
            region.add(entry)
        };
        let was_center = prev.as_ref().is_some_and(is_occupied_village);
        if let Some(old) = prev {
            self.count_entry_remove(&old);
        }
        if let Some(new_entry) = self
            .regions
            .get(&(rx, rz))
            .and_then(|r| r.entry_at(&pos))
            .cloned()
        {
            self.count_entry_add(&new_entry);
        }
        let is_center = self.is_center_entry(&pos);
        self.village_entry_changed(SectionPos::of(&pos), was_center, is_center);
    }

    pub fn add_portal(&mut self, pos: BlockPos) {
        self.add(pos, POI_TYPE_NETHER_PORTAL);
    }

    pub fn remove(&mut self, pos: &BlockPos) -> bool {
        let (rx, rz) = Self::region_coords(pos);
        let removed = {
            let region = self.get_or_load_region(rx, rz);
            region.remove(pos)
        };
        removed.is_some_and(|old| {
            self.count_entry_remove(&old);
            self.village_entry_changed(SectionPos::of(pos), is_occupied_village(&old), false);
            true
        })
    }

    pub fn add_poi(&mut self, pos: BlockPos, poi_type: PoiType) -> bool {
        let (rx, rz) = Self::region_coords(&pos);
        let prev = {
            let region = self.get_or_load_region(rx, rz);
            if region
                .entry_at(&pos)
                .is_some_and(|entry| entry.resolved_type() == Some(poi_type))
            {
                return false;
            }
            region.add(PoiEntry {
                x: pos.0.x,
                y: pos.0.y,
                z: pos.0.z,
                poi_type: poi_type_string(poi_type),
                free_tickets: poi_type.max_tickets(),
                parsed_type: Some(poi_type),
            })
        };
        let was_center = prev.as_ref().is_some_and(is_occupied_village);
        if let Some(old) = prev {
            self.count_entry_remove(&old);
        }
        let idx = usize::from(poi_type.id());
        if idx < POI_TYPE_SLOTS {
            self.total_by_type[idx] += 1;
            if poi_type.max_tickets() > 0 {
                self.has_space_by_type[idx] += 1;
            }
        }
        // The new entry has every ticket free, so it is never occupied.
        self.village_entry_changed(SectionPos::of(&pos), was_center, false);
        true
    }

    /// Shared-read version of [`Self::get_type`]; returns `None` if the region is not loaded or
    /// its file could not be read, so callers fall back to the `&mut` method.
    #[must_use]
    pub fn try_get_type(&self, pos: &BlockPos) -> Option<Option<PoiType>> {
        let (rx, rz) = Self::region_coords(pos);
        if !self.is_region_readable(rx, rz) {
            return None;
        }
        let region = self.regions.get(&(rx, rz))?;
        Some(region.entry_at(pos).and_then(PoiEntry::resolved_type))
    }

    /// Shared-read version of [`Self::exists`]; returns `None` if the region is not loaded or
    /// its file could not be read, so callers fall back to the `&mut` method.
    #[must_use]
    pub fn try_exists(&self, pos: &BlockPos, predicate: &dyn Fn(PoiType) -> bool) -> Option<bool> {
        Some(self.try_get_type(pos)?.is_some_and(predicate))
    }

    /// Shared-read version of [`Self::get_records_in_range`]; returns `None` if a region is not
    /// loaded or its file could not be read, so callers fall back to the `&mut` method.
    #[must_use]
    pub fn try_get_records_in_range(
        &self,
        predicate: &dyn Fn(PoiType) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<Vec<PoiRecord>> {
        let radius_sqr = i64::from(radius) * i64::from(radius);
        let mut records =
            self.records_in_square_loaded(predicate, center, radius, occupancy, false)?;
        records.retain(|record| distance_sq(center, record.pos) <= radius_sqr);
        sort_records(&mut records, center);
        Some(records)
    }

    /// Shared-read version of [`Self::find_all_closest_first_with_type`].
    #[must_use]
    pub fn try_find_all_closest_first_with_type(
        &self,
        predicate: &dyn Fn(PoiType) -> bool,
        filter: &dyn Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<Vec<(PoiType, BlockPos)>> {
        Some(
            self.try_get_records_in_range(predicate, center, radius, occupancy)?
                .into_iter()
                .filter(|record| filter(record.pos))
                .map(|record| (record.poi_type, record.pos))
                .collect(),
        )
    }

    /// Shared-read version of [`Self::sections_to_village`]; returns `None` if a region is not
    /// loaded or its file could not be read, or on a cache miss.
    #[must_use]
    pub fn try_sections_to_village(&self, section: SectionPos) -> Option<i32> {
        if Self::village_search_regions(section).any(|(rx, rz)| !self.is_region_readable(rx, rz)) {
            return None;
        }
        if self.village_centers.is_empty() {
            return Some(Self::MAX_VILLAGE_DISTANCE + 1);
        }
        self.village_distance_cache.get(&section).copied()
    }

    pub fn get_type(&mut self, pos: &BlockPos) -> Option<PoiType> {
        let (rx, rz) = Self::region_coords(pos);
        let region = self.get_or_load_region(rx, rz);
        let entry = region.entry_at(pos)?;
        entry.resolved_type()
    }

    pub fn exists(&mut self, pos: &BlockPos, predicate: &dyn Fn(PoiType) -> bool) -> bool {
        self.get_type(pos).is_some_and(predicate)
    }

    pub fn get_records_in_square(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        let mut records = self.records_in_square(predicate, center, radius, occupancy);
        sort_records(&mut records, center);
        records
    }

    pub fn get_records_in_range(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        let radius_sqr = i64::from(radius) * i64::from(radius);
        let mut records = self.records_in_square(predicate, center, radius, occupancy);
        records.retain(|record| distance_sq(center, record.pos) <= radius_sqr);
        sort_records(&mut records, center);
        records
    }

    pub fn find_closest(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        filter: &dyn Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<BlockPos> {
        self.get_records_in_range(predicate, center, radius, occupancy)
            .into_iter()
            .find(|record| filter(record.pos))
            .map(|record| record.pos)
    }

    pub fn find_closest_with_type(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<(PoiType, BlockPos)> {
        self.get_records_in_range(predicate, center, radius, occupancy)
            .into_iter()
            .next()
            .map(|record| (record.poi_type, record.pos))
    }

    pub fn find_all_closest_first_with_type(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        filter: &dyn Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<(PoiType, BlockPos)> {
        self.get_records_in_range(predicate, center, radius, occupancy)
            .into_iter()
            .filter(|record| filter(record.pos))
            .map(|record| (record.poi_type, record.pos))
            .collect()
    }

    pub fn take(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        filter: &dyn Fn(PoiType, BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
    ) -> Option<BlockPos> {
        let record = self
            .get_records_in_range(predicate, center, radius, Occupancy::HasSpace)
            .into_iter()
            .find(|record| filter(record.poi_type, record.pos))?;
        self.acquire_ticket(&record.pos).then_some(record.pos)
    }

    pub fn get_random<R: rand::Rng + ?Sized>(
        &mut self,
        predicate: &dyn Fn(PoiType) -> bool,
        filter: &dyn Fn(BlockPos) -> bool,
        occupancy: Occupancy,
        center: BlockPos,
        radius: i32,
        rng: &mut R,
    ) -> Option<BlockPos> {
        let mut records = self.get_records_in_range(predicate, center, radius, occupancy);
        records.shuffle(rng);
        records
            .into_iter()
            .find(|record| filter(record.pos))
            .map(|record| record.pos)
    }

    pub fn release(&mut self, pos: &BlockPos) -> bool {
        let (rx, rz) = Self::region_coords(pos);
        let transition = {
            let region = self.get_or_load_region(rx, rz);
            let Some(entry) = region.entry_at(pos) else {
                return false;
            };
            let Some(poi_type) = entry.resolved_type() else {
                return false;
            };
            let max_tickets = poi_type.max_tickets();
            if entry.free_tickets >= max_tickets {
                return false;
            }
            let Some(entry) = region.entry_at_mut(pos) else {
                return false;
            };
            let old_free = entry.free_tickets;
            entry.free_tickets += 1;
            (poi_type, old_free, entry.free_tickets, max_tickets)
        };
        let (poi_type, old_free, new_free, max_tickets) = transition;
        let idx = usize::from(poi_type.id());
        if idx < POI_TYPE_SLOTS {
            if old_free <= 0 && new_free > 0 {
                self.has_space_by_type[idx] += 1;
            }
            if old_free < max_tickets && new_free >= max_tickets {
                self.occupied_by_type[idx] = self.occupied_by_type[idx].saturating_sub(1);
            }
        }
        let village = poi_type.has_tag(&PointOfInterestType::MINECRAFT_VILLAGE);
        self.village_entry_changed(
            SectionPos::of(pos),
            village && old_free != max_tickets,
            village && new_free != max_tickets,
        );
        true
    }

    pub fn acquire_ticket(&mut self, pos: &BlockPos) -> bool {
        let (rx, rz) = Self::region_coords(pos);
        let transition = {
            let region = self.get_or_load_region(rx, rz);
            let Some(entry) = region.entry_at(pos) else {
                return false;
            };
            let Some(poi_type) = entry.resolved_type() else {
                return false;
            };
            if entry.free_tickets <= 0 {
                return false;
            }
            let max_tickets = poi_type.max_tickets();
            let Some(entry) = region.entry_at_mut(pos) else {
                return false;
            };
            let old_free = entry.free_tickets;
            entry.free_tickets -= 1;
            (poi_type, old_free, entry.free_tickets, max_tickets)
        };
        let (poi_type, old_free, new_free, max_tickets) = transition;
        let idx = usize::from(poi_type.id());
        if idx < POI_TYPE_SLOTS {
            if old_free > 0 && new_free <= 0 {
                self.has_space_by_type[idx] = self.has_space_by_type[idx].saturating_sub(1);
            }
            let was_occupied = old_free != max_tickets;
            let is_occupied = new_free != max_tickets;
            if !was_occupied && is_occupied {
                self.occupied_by_type[idx] += 1;
            } else if was_occupied && !is_occupied {
                self.occupied_by_type[idx] = self.occupied_by_type[idx].saturating_sub(1);
            }
        }
        let village = poi_type.has_tag(&PointOfInterestType::MINECRAFT_VILLAGE);
        self.village_entry_changed(
            SectionPos::of(pos),
            village && old_free != max_tickets,
            village && new_free != max_tickets,
        );
        true
    }

    pub const MAX_VILLAGE_DISTANCE: i32 = 6;

    /// Regions with at least one section within `MAX_VILLAGE_DISTANCE` (Manhattan) of `section`.
    /// Farther regions cannot change the result, so the village lookup never reads them.
    fn village_search_regions(section: SectionPos) -> impl Iterator<Item = (i32, i32)> {
        let gap = |s: i32, region: i32| {
            let lo = region << 5;
            let hi = lo + 31;
            if s < lo {
                lo - s
            } else if s > hi {
                s - hi
            } else {
                0
            }
        };
        let r = Self::MAX_VILLAGE_DISTANCE;
        ((section.x - r) >> 5..=(section.x + r) >> 5)
            .flat_map(move |rx| {
                ((section.z - r) >> 5..=(section.z + r) >> 5).map(move |rz| (rx, rz))
            })
            .filter(move |&(rx, rz)| gap(section.x, rx) + gap(section.z, rz) <= r)
    }

    pub fn sections_to_village(&mut self, section: SectionPos) -> i32 {
        const MAX_VILLAGE_DISTANCE_CACHE_ENTRIES: usize = 4096;
        for (rx, rz) in Self::village_search_regions(section) {
            self.ensure_region_loaded(rx, rz);
        }
        if self.village_centers.is_empty() {
            return Self::MAX_VILLAGE_DISTANCE + 1;
        }
        if let Some(&cached) = self.village_distance_cache.get(&section) {
            return cached;
        }
        let mut best = Self::MAX_VILLAGE_DISTANCE + 1;
        if self.village_centers.len() <= 256 {
            for center in &self.village_centers {
                // i64 so far-apart sections (e.g. near i32::MIN in y) cannot overflow.
                let d = (i64::from(center.x) - i64::from(section.x)).abs()
                    + (i64::from(center.y) - i64::from(section.y)).abs()
                    + (i64::from(center.z) - i64::from(section.z)).abs();
                if d < i64::from(best) {
                    best = i32::try_from(d).unwrap_or(best);
                    if best == 0 {
                        break;
                    }
                }
            }
        } else {
            'outer: for distance in 0..=Self::MAX_VILLAGE_DISTANCE {
                for dx in -distance..=distance {
                    let dx_abs = dx.abs();
                    for dy in -(distance - dx_abs)..=(distance - dx_abs) {
                        let rem = distance - dx_abs - dy.abs();
                        if self.village_centers.contains(&SectionPos::new(
                            section.x + dx,
                            section.y + dy,
                            section.z + rem,
                        )) || (rem != 0
                            && self.village_centers.contains(&SectionPos::new(
                                section.x + dx,
                                section.y + dy,
                                section.z - rem,
                            )))
                        {
                            best = distance;
                            break 'outer;
                        }
                    }
                }
            }
        }
        if self.village_distance_cache.len() >= MAX_VILLAGE_DISTANCE_CACHE_ENTRIES {
            self.village_distance_cache.clear();
        }
        self.village_distance_cache.insert(section, best);
        best
    }

    pub fn refresh_section(&mut self, section: SectionPos, found: &[(BlockPos, PoiType)]) {
        let (removed_entries, added_entries) = {
            let region = self.get_or_load_region(section.x >> 5, section.z >> 5);
            if region.load_failed {
                region.refreshed_sections.insert(section);
                region.mark_dirty(section.x, section.z);
            }

            let found_positions: FxHashMap<(i32, i32, i32), PoiType> = found
                .iter()
                .map(|(pos, poi_type)| ((pos.0.x, pos.0.y, pos.0.z), *poi_type))
                .collect();

            let stale: Vec<(i32, i32, i32)> = region
                .section_entries(section)
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(|(key, entry)| {
                            if PoiType::from_name(&entry.poi_type).is_none()
                                || found_positions.contains_key(key)
                            {
                                None
                            } else {
                                Some(*key)
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut removed_entries = Vec::with_capacity(stale.len());
            for key in stale {
                if let Some(old) = region.remove(&BlockPos(Vector3::new(key.0, key.1, key.2))) {
                    removed_entries.push(old);
                }
            }

            let mut added_entries = Vec::new();
            // One update per position: with duplicates in `found`, only the last one is stored.
            for (&(x, y, z), &poi_type) in &found_positions {
                let pos = BlockPos(Vector3::new(x, y, z));
                let unchanged = region
                    .entry_at(&pos)
                    .is_some_and(|entry| entry.resolved_type() == Some(poi_type));
                if unchanged {
                    continue;
                }
                let entry = PoiEntry {
                    x,
                    y,
                    z,
                    poi_type: poi_type_string(poi_type),
                    free_tickets: poi_type.max_tickets(),
                    parsed_type: Some(poi_type),
                };
                if let Some(old) = region.add(entry.clone()) {
                    removed_entries.push(old);
                }
                added_entries.push(entry);
            }
            (removed_entries, added_entries)
        };
        for old in &removed_entries {
            self.count_entry_remove(old);
        }
        for new_entry in &added_entries {
            self.count_entry_add(new_entry);
        }
        self.update_village_center(section);
    }

    /// Get all POI positions within a square radius (for portal search)
    #[expect(clippy::similar_names)]
    pub fn get_in_square(
        &mut self,
        center: BlockPos,
        radius: i32,
        poi_type: Option<&str>,
    ) -> Vec<BlockPos> {
        let min_x = center.0.x - radius;
        let max_x = center.0.x + radius;
        let min_z = center.0.z - radius;
        let max_z = center.0.z + radius;

        // Calculate which regions we need to check
        let min_rx = (min_x >> 4) >> 5;
        let max_rx = (max_x >> 4) >> 5;
        let min_rz = (min_z >> 4) >> 5;
        let max_rz = (max_z >> 4) >> 5;

        let mut results = Vec::new();

        for rx in min_rx..=max_rx {
            for rz in min_rz..=max_rz {
                let region = self.get_or_load_region(rx, rz);
                for entry in region.get_all() {
                    if let Some(filter_type) = poi_type
                        && entry.poi_type != filter_type
                    {
                        continue;
                    }

                    let dx = (entry.x - center.0.x).abs();
                    let dz = (entry.z - center.0.z).abs();
                    if dx <= radius && dz <= radius {
                        results.push(entry.pos());
                    }
                }
            }
        }

        results
    }

    /// Finds the closest POI whose type matches `matches`, considering
    /// entries within `radius` blocks of `center` on the x/z axes (like
    /// vanilla's `PoiManager.findClosestWithType`: a chebyshev square gather
    /// followed by picking the smallest 3D squared distance).
    ///
    /// Returns the entry's position together with its type.
    pub fn find_closest_matching(
        &mut self,
        center: BlockPos,
        radius: i32,
        matches: impl Fn(&str) -> bool,
    ) -> Option<(BlockPos, String)> {
        self.find_closest_where(center, radius, |poi_type, _| matches(poi_type))
    }

    pub fn find_closest_where(
        &mut self,
        center: BlockPos,
        radius: i32,
        matches: impl Fn(&str, BlockPos) -> bool,
    ) -> Option<(BlockPos, String)> {
        let min_rx = ((center.0.x - radius) >> 4) >> 5;
        let max_rx = ((center.0.x + radius) >> 4) >> 5;
        let min_rz = ((center.0.z - radius) >> 4) >> 5;
        let max_rz = ((center.0.z + radius) >> 4) >> 5;

        let mut best: Option<(BlockPos, String, i64)> = None;

        for rx in min_rx..=max_rx {
            for rz in min_rz..=max_rz {
                let region = self.get_or_load_region(rx, rz);
                for entry in region.get_all() {
                    if (entry.x - center.0.x).abs() > radius
                        || (entry.z - center.0.z).abs() > radius
                        || !matches(&entry.poi_type, entry.pos())
                    {
                        continue;
                    }

                    let dx = i64::from(entry.x - center.0.x);
                    let dy = i64::from(entry.y - center.0.y);
                    let dz = i64::from(entry.z - center.0.z);
                    let distance_sq = dx * dx + dy * dy + dz * dz;

                    if best.as_ref().is_none_or(|(_, _, d)| distance_sq < *d) {
                        best = Some((entry.pos(), entry.poi_type.clone(), distance_sq));
                    }
                }
            }
        }

        best.map(|(pos, poi_type, _)| (pos, poi_type))
    }

    pub fn save_all(&mut self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.folder)?;

        let mut saved = 0;
        let mut unsaved = 0;
        for ((rx, rz), region) in &mut self.regions {
            if region.load_failed {
                if region.is_dirty() {
                    warn!("Not saving POI region r.{rx}.{rz}.mca: its file could not be read");
                    unsaved += 1;
                }
                continue;
            }
            if region.is_dirty() {
                let path = self.folder.join(format!("r.{rx}.{rz}.mca"));
                region.save(&path)?;
                saved += 1;
            }
        }

        if saved > 0 {
            info!("Saved {saved} POI region(s)");
        }
        if unsaved > 0 {
            return Err(std::io::Error::other(format!(
                "{unsaved} POI region(s) with changes were not saved because their files could not be read"
            )));
        }
        Ok(())
    }

    /// Get count of loaded regions
    #[must_use]
    pub fn loaded_region_count(&self) -> usize {
        self.regions.len()
    }

    /// Get total POI count across all loaded regions
    #[must_use]
    pub fn total_poi_count(&self) -> usize {
        self.regions.values().map(|r| r.get_all().len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poi_entry() {
        let entry = PoiEntry::new_portal(BlockPos(Vector3::new(100, 64, 200)));
        assert_eq!(entry.x, 100);
        assert_eq!(entry.y, 64);
        assert_eq!(entry.z, 200);
        assert_eq!(entry.poi_type, POI_TYPE_NETHER_PORTAL);
    }

    #[test]
    fn poi_region() {
        let mut region = PoiRegion::new();
        region.add(PoiEntry::new_portal(BlockPos(Vector3::new(100, 64, 200))));
        region.add(PoiEntry::new_portal(BlockPos(Vector3::new(101, 64, 200))));

        assert_eq!(region.get_all().len(), 2);
        assert!(region.is_dirty());

        region.remove(&BlockPos(Vector3::new(100, 64, 200)));
        assert_eq!(region.get_all().len(), 1);
    }

    #[test]
    fn poi_find_closest_matching() {
        let mut storage = PoiStorage::new(std::env::temp_dir().join("pumpkin_poi_closest_test"));

        storage.add_portal(BlockPos(Vector3::new(100, 64, 100)));
        storage.add_portal(BlockPos(Vector3::new(120, 64, 100)));
        storage.add(BlockPos(Vector3::new(101, 64, 100)), "minecraft:home");

        let center = BlockPos(Vector3::new(105, 64, 100));
        let (pos, poi_type) = storage
            .find_closest_matching(center, 256, |t| t == POI_TYPE_NETHER_PORTAL)
            .unwrap();
        assert_eq!(pos, BlockPos(Vector3::new(100, 64, 100)));
        assert_eq!(poi_type, POI_TYPE_NETHER_PORTAL);

        // The overall closest one ignores the type filter mismatch above.
        let (pos, poi_type) = storage
            .find_closest_matching(center, 256, |_| true)
            .unwrap();
        assert_eq!(pos, BlockPos(Vector3::new(101, 64, 100)));
        assert_eq!(poi_type, "minecraft:home");

        assert!(
            storage
                .find_closest_matching(center, 256, |t| t == "minecraft:lodestone")
                .is_none()
        );
        // Out of horizontal range.
        assert!(
            storage
                .find_closest_matching(BlockPos(Vector3::new(1000, 64, 100)), 16, |_| true)
                .is_none()
        );
    }

    #[test]
    fn poi_storage_mca() {
        let dir = std::env::temp_dir().join("pumpkin_poi_mca_test");
        let _ = std::fs::remove_dir_all(&dir);

        let mut storage = PoiStorage::new(dir.join("poi"));

        storage.add_portal(BlockPos(Vector3::new(100, 64, 100)));
        storage.add_portal(BlockPos(Vector3::new(110, 64, 100)));
        storage.add_portal(BlockPos(Vector3::new(1000, 64, 1000))); // Different region

        let results = storage.get_in_square(
            BlockPos(Vector3::new(105, 64, 100)),
            16,
            Some(POI_TYPE_NETHER_PORTAL),
        );
        assert_eq!(results.len(), 2);

        storage.save_all().unwrap();

        // Verify .mca file was created
        let mca_path = dir.join("poi").join("r.0.0.mca");
        assert!(mca_path.exists());

        // Reload and verify
        let mut storage2 = PoiStorage::new(dir.join("poi"));
        let results2 = storage2.get_in_square(
            BlockPos(Vector3::new(105, 64, 100)),
            16,
            Some(POI_TYPE_NETHER_PORTAL),
        );
        assert_eq!(results2.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poi_ticket_round_trip() {
        let dir = std::env::temp_dir().join("pumpkin_poi_ticket_test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut storage = PoiStorage::new(dir);

        let meeting = BlockPos(Vector3::new(0, 64, 0));
        let home = BlockPos(Vector3::new(5, 64, 0));
        assert!(storage.add_poi(meeting, PoiType::Meeting));
        assert!(storage.add_poi(home, PoiType::Home));

        let meeting_records = storage.get_records_in_range(
            &|poi_type| poi_type == PoiType::Meeting,
            meeting,
            1,
            Occupancy::Any,
        );
        assert_eq!(meeting_records.len(), 1);
        assert_eq!(
            meeting_records[0].free_tickets,
            PoiType::Meeting.max_tickets()
        );

        let center = BlockPos(Vector3::new(0, 64, 0));
        assert_eq!(
            storage.take(
                &|poi_type| poi_type == PoiType::Home,
                &|_, _| true,
                center,
                16
            ),
            Some(home)
        );
        assert_eq!(
            storage.take(
                &|poi_type| poi_type == PoiType::Home,
                &|_, _| true,
                center,
                16
            ),
            None
        );
        assert!(storage.release(&home));
        assert!(!storage.release(&home));
        assert!(storage.acquire_ticket(&home));
        assert!(!storage.acquire_ticket(&home));
    }

    #[test]
    fn poi_occupancy_filters() {
        let dir = std::env::temp_dir().join("pumpkin_poi_occupancy_test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut storage = PoiStorage::new(dir);

        let meeting = BlockPos(Vector3::new(0, 64, 0));
        let home = BlockPos(Vector3::new(10, 64, 0));
        assert!(storage.add_poi(meeting, PoiType::Meeting));
        assert!(storage.add_poi(home, PoiType::Home));
        assert_eq!(
            storage.take(&|poi_type| poi_type == PoiType::Home, &|_, _| true, home, 1),
            Some(home)
        );

        let has_space = storage.get_records_in_range(&|_| true, meeting, 32, Occupancy::HasSpace);
        assert_eq!(has_space.len(), 1);
        assert_eq!(has_space[0].pos, meeting);

        let occupied = storage.get_records_in_range(&|_| true, meeting, 32, Occupancy::IsOccupied);
        assert_eq!(occupied.len(), 1);
        assert_eq!(occupied[0].pos, home);

        let any = storage.get_records_in_range(&|_| true, meeting, 32, Occupancy::Any);
        assert_eq!(any.len(), 2);
    }

    #[test]
    fn poi_sections_to_village() {
        let dir = std::env::temp_dir().join("pumpkin_poi_village_test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut storage = PoiStorage::new(dir);

        let home = BlockPos(Vector3::new(0, 64, 0));
        assert!(storage.add_poi(home, PoiType::Home));
        let origin = SectionPos::of(&home);
        assert_eq!(
            storage.sections_to_village(origin),
            PoiStorage::MAX_VILLAGE_DISTANCE + 1
        );

        assert_eq!(
            storage.take(&|poi_type| poi_type == PoiType::Home, &|_, _| true, home, 1),
            Some(home)
        );
        assert_eq!(storage.sections_to_village(origin), 0);
        assert_eq!(
            storage.sections_to_village(SectionPos::new(origin.x + 3, origin.y, origin.z)),
            3
        );
        assert_eq!(
            storage.sections_to_village(SectionPos::new(origin.x, origin.y, origin.z + 6)),
            6
        );
        assert_eq!(
            storage.sections_to_village(SectionPos::new(origin.x, origin.y + 7, origin.z)),
            PoiStorage::MAX_VILLAGE_DISTANCE + 1
        );
    }

    #[test]
    fn poi_village_lookup_edges() {
        let dir = std::env::temp_dir().join("pumpkin_poi_village_edges_test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut storage = PoiStorage::new(dir);

        // Only regions with a section within the search radius are read.
        let regions: Vec<_> =
            PoiStorage::village_search_regions(SectionPos::new(4, 4, 4)).collect();
        assert_eq!(regions, vec![(-1, 0), (0, -1), (0, 0)]);

        let home = BlockPos(Vector3::new(0, 96, 0));
        assert!(storage.add_poi(home, PoiType::Home));
        assert!(storage.acquire_ticket(&home));
        assert_eq!(storage.sections_to_village(SectionPos::of(&home)), 0);
        // Far-apart sections must not overflow the distance math.
        assert_eq!(
            storage.sections_to_village(SectionPos::new(0, i32::MIN + 6, 0)),
            PoiStorage::MAX_VILLAGE_DISTANCE + 1
        );
        // Releasing the last occupied village POI clears the section's village status.
        assert!(storage.release(&home));
        assert_eq!(
            storage.sections_to_village(SectionPos::of(&home)),
            PoiStorage::MAX_VILLAGE_DISTANCE + 1
        );
    }

    #[test]
    fn poi_unreadable_region_is_never_saved_over() {
        let dir = std::env::temp_dir().join("pumpkin_poi_unreadable_test");
        let _ = std::fs::remove_dir_all(&dir);
        // A directory where the region file should be makes the read fail.
        let region_path = dir.join("r.0.0.mca");
        std::fs::create_dir_all(&region_path).unwrap();
        let mut storage = PoiStorage::new(dir);

        // A readable neighbor's POIs still come back when the query also covers the bad region.
        let neighbor = BlockPos(Vector3::new(-1, 64, 1));
        assert!(storage.add_poi(neighbor, PoiType::Home));
        let found = storage.get_records_in_range(&|_| true, neighbor, 8, Occupancy::Any);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].pos, neighbor);

        // A removal of a position the stand-in never held is still an unsaved change.
        assert!(!storage.remove(&BlockPos(Vector3::new(2, 64, 2))));
        assert!(storage.save_all().is_err());

        let pos = BlockPos(Vector3::new(1, 64, 1));
        assert!(storage.add_poi(pos, PoiType::Home));
        // Shared reads report the stand-in as not loaded, so callers fall back and retry.
        assert_eq!(storage.try_get_type(&pos), None);
        // The unsaved stand-in is reported, and the unreadable file is left alone.
        assert!(storage.save_all().is_err());
        assert!(region_path.is_dir());

        // Once the file reads, the change accepted meanwhile is kept and saved normally.
        std::fs::remove_dir(&region_path).unwrap();
        storage.failed_reads.clear(); // skip the retry interval
        assert_eq!(storage.get_type(&pos), Some(PoiType::Home));
        assert_eq!(storage.total_poi_count(), 2);
        assert_eq!(
            storage
                .get_records_in_range(&|_| true, pos, 8, Occupancy::Any)
                .len(),
            2
        );
        assert!(storage.save_all().is_ok());
        assert!(region_path.is_file());
    }

    #[test]
    fn poi_recovered_region_keeps_saved_tickets() {
        let dir = std::env::temp_dir().join("pumpkin_poi_recovered_tickets_test");
        let _ = std::fs::remove_dir_all(&dir);
        let home = BlockPos(Vector3::new(1, 64, 1));
        let mut storage = PoiStorage::new(dir.clone());
        assert!(storage.add_poi(home, PoiType::Home));
        assert!(storage.acquire_ticket(&home));
        storage.save_all().unwrap();

        // Make the saved file unreadable, then scan the section while it is.
        let region_path = dir.join("r.0.0.mca");
        let saved = dir.join("r.0.0.mca.bak");
        std::fs::rename(&region_path, &saved).unwrap();
        std::fs::create_dir(&region_path).unwrap();
        let mut storage = PoiStorage::new(dir);
        storage.refresh_section(SectionPos::of(&home), &[(home, PoiType::Home)]);

        std::fs::remove_dir(&region_path).unwrap();
        std::fs::rename(&saved, &region_path).unwrap();
        storage.failed_reads.clear(); // skip the retry interval
        let occupied = storage.get_records_in_range(&|_| true, home, 1, Occupancy::IsOccupied);
        assert_eq!(occupied.len(), 1);
        assert_eq!(occupied[0].pos, home);
        storage.save_all().unwrap();

        // An empty rescan while the file is unreadable removes the saved entry on recovery.
        std::fs::rename(&region_path, &saved).unwrap();
        std::fs::create_dir(&region_path).unwrap();
        let mut storage = PoiStorage::new(region_path.parent().unwrap().to_path_buf());
        storage.refresh_section(SectionPos::of(&home), &[]);
        std::fs::remove_dir(&region_path).unwrap();
        std::fs::rename(&saved, &region_path).unwrap();
        storage.failed_reads.clear();
        assert_eq!(storage.get_type(&home), None);
    }

    #[test]
    fn poi_refresh_section_with_duplicate_positions() {
        let dir = std::env::temp_dir().join("pumpkin_poi_refresh_dupes_test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut storage = PoiStorage::new(dir);

        let pos = BlockPos(Vector3::new(1, 64, 1));
        let section = SectionPos::of(&pos);
        storage.refresh_section(section, &[(pos, PoiType::Home), (pos, PoiType::Meeting)]);
        assert_eq!(storage.get_type(&pos), Some(PoiType::Meeting));
        storage.refresh_section(section, &[]);
        assert!(!storage.has_any_for_occupancy(Occupancy::Any));
    }

    #[test]
    fn poi_refresh_section() {
        let dir = std::env::temp_dir().join("pumpkin_poi_refresh_test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut storage = PoiStorage::new(dir);

        let keep = BlockPos(Vector3::new(1, 64, 1));
        let replace = BlockPos(Vector3::new(2, 64, 2));
        let stale = BlockPos(Vector3::new(3, 64, 3));
        let unknown = BlockPos(Vector3::new(4, 64, 4));
        let new = BlockPos(Vector3::new(5, 64, 5));

        assert!(storage.add_poi(keep, PoiType::Home));
        assert!(storage.add_poi(replace, PoiType::Home));
        assert!(storage.add_poi(stale, PoiType::Home));
        storage.add(unknown, "minecraft:unknown_poi");
        assert_eq!(
            storage.take(&|poi_type| poi_type == PoiType::Home, &|_, _| true, keep, 0),
            Some(keep)
        );

        let section = SectionPos::of(&keep);
        storage.refresh_section(
            section,
            &[
                (keep, PoiType::Home),
                (replace, PoiType::Meeting),
                (new, PoiType::Home),
            ],
        );

        assert_eq!(storage.get_type(&keep), Some(PoiType::Home));
        assert!(!storage.acquire_ticket(&keep));
        assert_eq!(storage.get_type(&replace), Some(PoiType::Meeting));
        let replaced = storage.get_records_in_range(
            &|poi_type| poi_type == PoiType::Meeting,
            replace,
            0,
            Occupancy::Any,
        );
        assert_eq!(replaced.len(), 1);
        assert_eq!(replaced[0].free_tickets, PoiType::Meeting.max_tickets());
        assert_eq!(storage.get_type(&stale), None);
        assert_eq!(
            storage.get_in_square(unknown, 0, Some("minecraft:unknown_poi")),
            vec![unknown]
        );
        assert_eq!(storage.get_type(&new), Some(PoiType::Home));
        assert!(storage.acquire_ticket(&new));
        assert_eq!(storage.total_poi_count(), 4);
    }

    #[test]
    fn poi_save_and_reload_typed() {
        let dir = std::env::temp_dir().join("pumpkin_poi_typed_reload_test");
        let _ = std::fs::remove_dir_all(&dir);

        let home = BlockPos(Vector3::new(0, 64, 0));
        let meeting = BlockPos(Vector3::new(20, 64, 0));
        let mut storage = PoiStorage::new(dir.join("poi"));
        assert!(storage.add_poi(home, PoiType::Home));
        assert!(storage.add_poi(meeting, PoiType::Meeting));
        assert_eq!(
            storage.take(&|poi_type| poi_type == PoiType::Home, &|_, _| true, home, 1),
            Some(home)
        );
        storage.save_all().unwrap();

        let mut reloaded = PoiStorage::new(dir.join("poi"));
        assert_eq!(reloaded.get_type(&home), Some(PoiType::Home));
        let home_records = reloaded.get_records_in_range(
            &|poi_type| poi_type == PoiType::Home,
            home,
            8,
            Occupancy::IsOccupied,
        );
        assert_eq!(home_records.len(), 1);
        assert_eq!(home_records[0].free_tickets, 0);
        let meeting_records = reloaded.get_records_in_range(
            &|poi_type| poi_type == PoiType::Meeting,
            home,
            32,
            Occupancy::Any,
        );
        assert_eq!(meeting_records.len(), 1);
        assert_eq!(
            meeting_records[0].free_tickets,
            PoiType::Meeting.max_tickets()
        );
        assert_eq!(
            reloaded.find_closest_with_type(
                &|poi_type| poi_type == PoiType::Meeting,
                home,
                32,
                Occupancy::Any
            ),
            Some((PoiType::Meeting, meeting))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
