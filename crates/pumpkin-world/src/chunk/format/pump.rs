use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    time::Duration,
};

use bytes::{Buf, BufMut, Bytes};
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::FxHashMap;
use tracing::warn;
use xxhash_rust::xxh64::xxh64;

use crate::chunk::{
    ChunkReadingError, ChunkSerializingError, ChunkWritingError,
    format::{
        anvil::{CHUNK_COUNT, SectorBitmap, SingleChunkDataSerializer},
        zstd,
    },
    io::{RegionFile, read_exact_at, write_all_at},
};

/// Magic signature and format version (`"PUMP"` + version 1).
const SIGNATURE: [u8; 8] = *b"PUMP\x00\x00\x00\x01";

/// Magic prefix for a native `.pump` binary chunk payload.
pub const PUMP_CHUNK_MAGIC: [u8; 4] = *b"PCHK";

/// Per-chunk frame header: `u32` uncompressed byte length + `u64` `XXH64` checksum.
const CHUNK_FRAME_HEADER_BYTES: usize = 12;

/// Upper bound on a single decompressed chunk payload (64 MiB) to guard against corrupt headers.
const MAX_DECOMPRESSED_CHUNK_BYTES: usize = 64 * 1024 * 1024;

/// Sector alignment in bytes. 256-byte sectors keep 32-bit sector offsets able to address up to
/// 1 TiB per region file while wasting 16x less tail padding than Anvil's 4 KiB sectors.
const SECTOR_BYTES: usize = 256;

/// Sector 0 holds the 256-byte superblock; sectors 1..33 hold 1024 `(offset: u32, length: u32)`
/// entries (8192 bytes).
const HEADER_SECTORS: u32 = 33;
const HEADER_BYTES: usize = HEADER_SECTORS as usize * SECTOR_BYTES;

const fn sector_count(byte_len: u32) -> u32 {
    byte_len.div_ceil(SECTOR_BYTES as u32)
}

/// A `.pump` region file.
///
/// Only the 8 KiB offset/length table and sector bitmap live in memory. Staged chunks are
/// zstd-compressed in parallel on Rayon and written into free 256-byte sectors before the header
/// is updated at offset 0, so a crash at any point leaves every chunk readable in either its old
/// or its new version.
pub struct PumpFile {
    path: PathBuf,
    region: Vector2<i32>,
    file: Option<File>,
    file_len: u64,
    offsets: Box<[u32]>,
    lengths: Box<[u32]>,
    // Retain damaged sectors. A zero length keeps an out-of-file pointer
    // invalid even after a neighboring write extends the file.
    pending_header_rewrite: bool,
    invalid_entries: FxHashMap<usize, (u32, u32)>,
    used_sectors: SectorBitmap,
    staged: FxHashMap<usize, Bytes>,
    unsynced: bool,
}

impl PumpFile {
    fn flush_with_sync(
        &mut self,
        sync: bool,
        sync_file: impl Fn(&File) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if self.staged.is_empty() {
            if sync
                && self.unsynced
                && let Some(file) = &self.file
            {
                if self.pending_header_rewrite {
                    write_all_at(file, &self.header_bytes(), 0)?;
                }
                sync_file(file)?;
                self.pending_header_rewrite = false;
                self.unsynced = false;
            }
            return Ok(());
        }

        if self.pending_header_rewrite {
            // Persist the markers before any payload write can make the old
            // pointers readable, even if publishing the final header fails.
            let header = self.header_bytes();
            let file = self.file()?;
            write_all_at(file, &header, 0)?;
            sync_file(file)?;
            self.pending_header_rewrite = false;
        }

        let mut used_sectors = self.used_sectors.clone();
        let mut free_runs = self.used_sectors.free_runs();
        let mut offsets = self.offsets.clone();
        let mut lengths = self.lengths.clone();
        let mut freed = Vec::new();
        let mut writes = Vec::with_capacity(self.staged.len());

        let mut staged: Vec<_> = self.staged.iter().collect();
        staged.sort_unstable_by_key(|(index, _)| **index);
        for (&index, chunk) in staged {
            let len = u32::try_from(chunk.len()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "chunk too large")
            })?;
            if len == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "encoded chunk cannot be empty",
                ));
            }
            let count = sector_count(len);
            let padded_len = count as usize * SECTOR_BYTES;
            let mut record = Vec::with_capacity(padded_len);
            record.extend_from_slice(chunk);
            record.resize(padded_len, 0);

            let offset = free_runs.allocate(count)?;
            used_sectors.set(offset, count, true);
            if offsets[index] != 0 {
                freed.push((offsets[index], sector_count(lengths[index])));
            }
            offsets[index] = offset;
            lengths[index] = len;
            writes.push((offset, record));
        }

        writes.sort_unstable_by_key(|(offset, _)| *offset);
        let file = self.file()?;
        let mut file_end = 0;
        let mut run_start = 0;
        let mut run: Vec<u8> = Vec::new();
        for (offset, record) in writes {
            let position = u64::from(offset) * SECTOR_BYTES as u64;
            if !run.is_empty() && run_start + run.len() as u64 != position {
                write_all_at(file, &run, run_start)?;
                run.clear();
            }
            if run.is_empty() {
                run_start = position;
            }
            run.extend_from_slice(&record);
            file_end = position + record.len() as u64;
        }
        if !run.is_empty() {
            write_all_at(file, &run, run_start)?;
        }

        let old_offsets = std::mem::replace(&mut self.offsets, offsets);
        let old_lengths = std::mem::replace(&mut self.lengths, lengths);
        if let Err(err) = self.publish_header() {
            self.offsets = old_offsets;
            self.lengths = old_lengths;
            return Err(err);
        }
        for (offset, count) in freed {
            used_sectors.set(offset, count, false);
        }
        // A later sync failure leaves the replacement header visible.
        for index in self.staged.keys() {
            self.invalid_entries.remove(index);
        }
        self.file_len = self.file_len.max(file_end).max(HEADER_BYTES as u64);
        self.used_sectors = used_sectors;
        if sync && let Some(file) = &self.file {
            sync_file(file)?;
            self.unsynced = false;
        }
        self.truncate_unused_tail();
        self.staged.clear();
        Ok(())
    }

    fn truncate_unused_tail(&mut self) {
        let used_len = u64::from(self.used_sectors.end()) * SECTOR_BYTES as u64;
        if used_len >= self.file_len {
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        match file.set_len(used_len) {
            Ok(()) => self.file_len = used_len,
            Err(err) => warn!("Failed to shrink {}: {err}", self.path.display()),
        }
    }

    fn publish_header(&mut self) -> std::io::Result<()> {
        let header = self.header_bytes();
        let file = self.file()?;
        let result = write_all_at(file, &header, 0);
        // A failed write may have published a prefix. The caller rolls back
        // the tables, so the next sync must rewrite them even without payloads.
        self.unsynced = true;
        self.pending_header_rewrite |= result.is_err();
        result
    }

    fn header_bytes(&self) -> Vec<u8> {
        let mut header = Vec::with_capacity(HEADER_BYTES);
        header.put_slice(&SIGNATURE);
        header.put_i32(self.region.x);
        header.put_i32(self.region.y);
        header.resize(SECTOR_BYTES, 0);
        for index in 0..CHUNK_COUNT {
            let (offset, len) = self
                .invalid_entries
                .get(&index)
                .copied()
                .filter(|_| self.offsets[index] == 0)
                .unwrap_or((self.offsets[index], self.lengths[index]));
            header.put_u32(offset);
            header.put_u32(len);
        }
        header
    }

    fn file(&mut self) -> std::io::Result<&File> {
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&self.path)?;
            self.file_len = file.metadata()?.len();
            self.file = Some(file);
        }
        self.file
            .as_ref()
            .ok_or_else(|| std::io::Error::other("region file is not open"))
    }
}

impl RegionFile for PumpFile {
    type Config = ();
    type Encoded = Bytes;
    type Raw = Bytes;

    // Writes only touch the changed chunks, so there is nothing to gain from waiting.
    const FLUSH_DELAY: Duration = Duration::ZERO;
    const CACHE_CAPACITY: usize = 64;

    fn file_name(region: Vector2<i32>) -> String {
        format!("r.{}.{}.pump", region.x, region.y)
    }

    fn open(path: &Path, region: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        let mut this = Self {
            path: path.to_path_buf(),
            region,
            file: None,
            file_len: 0,
            offsets: vec![0; CHUNK_COUNT].into_boxed_slice(),
            lengths: vec![0; CHUNK_COUNT].into_boxed_slice(),
            pending_header_rewrite: false,
            invalid_entries: FxHashMap::default(),
            used_sectors: SectorBitmap::default(),
            staged: FxHashMap::default(),
            unsynced: false,
        };
        this.used_sectors.set(0, HEADER_SECTORS, true);

        let file = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(this),
            Err(err) => return Err(ChunkReadingError::IoError(err)),
        };
        let file_len = file.metadata().map_err(ChunkReadingError::IoError)?.len();
        if file_len == 0 {
            this.file = Some(file);
            return Ok(this);
        }
        if file_len < HEADER_BYTES as u64 {
            return Err(ChunkReadingError::InvalidHeader);
        }

        let mut header = vec![0; HEADER_BYTES];
        read_exact_at(&file, &mut header, 0).map_err(ChunkReadingError::IoError)?;
        if header[..SIGNATURE.len()] != SIGNATURE {
            return Err(ChunkReadingError::InvalidHeader);
        }

        let mut table = &header[SECTOR_BYTES..];
        for index in 0..CHUNK_COUNT {
            let offset = table.get_u32();
            let len = table.get_u32();
            if offset == 0 && len == 0 {
                continue;
            }
            let count = sector_count(len);
            let end_byte = u64::from(offset) * SECTOR_BYTES as u64 + u64::from(len);
            if offset < HEADER_SECTORS
                || len == 0
                || end_byte > file_len
                || offset.checked_add(count).is_none()
            {
                warn!(
                    "Pump region {} has an invalid entry at index {index}: offset {offset}, len {len}",
                    path.display()
                );
                let marker_len = if offset >= HEADER_SECTORS && len != 0 {
                    this.pending_header_rewrite = true;
                    0
                } else {
                    len
                };
                this.invalid_entries.insert(index, (offset, marker_len));
                continue;
            }
            this.offsets[index] = offset;
            this.lengths[index] = len;
            this.used_sectors.claim_record(offset, count);
        }

        if !this.invalid_entries.is_empty() {
            let sectors = u32::try_from(file_len.div_ceil(SECTOR_BYTES as u64))
                .map_err(|_| ChunkReadingError::RegionIsInvalid)?;
            this.used_sectors.set(0, sectors, true);
        }
        this.file = Some(file);
        this.file_len = file_len;
        Ok(this)
    }

    fn has_chunk(&self, index: usize) -> bool {
        self.staged.contains_key(&index) || (self.offsets[index] != 0 && self.lengths[index] != 0)
    }

    fn delete_chunk(&mut self, index: usize) -> std::io::Result<bool> {
        if let Some(entry) = self.invalid_entries.remove(&index) {
            if let Err(error) = self.publish_header() {
                self.invalid_entries.insert(index, entry);
                return Err(error);
            }
            self.staged.remove(&index);
            return Ok(true);
        }
        let offset = self.offsets[index];
        let len = self.lengths[index];
        if offset == 0 || len == 0 {
            return Ok(self.staged.remove(&index).is_some());
        }

        self.offsets[index] = 0;
        self.lengths[index] = 0;

        if self.file.is_some() {
            if let Err(err) = self.publish_header() {
                self.offsets[index] = offset;
                self.lengths[index] = len;
                return Err(err);
            }
            self.used_sectors.set(offset, sector_count(len), false);
            self.truncate_unused_tail();
        } else {
            self.used_sectors.set(offset, sector_count(len), false);
        }

        self.staged.remove(&index);
        Ok(true)
    }

    fn read_chunk(&self, index: usize) -> Result<Option<Bytes>, ChunkReadingError> {
        if let Some(staged) = self.staged.get(&index) {
            return Ok(Some(staged.clone()));
        }
        let offset = self.offsets[index];
        let len = self.lengths[index];
        let Some(file) = &self.file else {
            return Ok(None);
        };
        if offset == 0 || len == 0 {
            return Ok(None);
        }

        let start = u64::from(offset) * SECTOR_BYTES as u64;
        let mut buf = vec![0; len as usize];
        read_exact_at(file, &mut buf, start).map_err(ChunkReadingError::IoError)?;
        Ok(Some(buf.into()))
    }

    fn read_entity_chunk(&self, index: usize) -> Result<Option<Self::Raw>, ChunkReadingError> {
        if self.invalid_entries.contains_key(&index) && !self.staged.contains_key(&index) {
            return Err(ChunkReadingError::RegionIsInvalid);
        }
        self.read_chunk(index)
    }

    fn decode_chunk(raw: Bytes) -> Result<Bytes, ChunkReadingError> {
        if raw.len() < CHUNK_FRAME_HEADER_BYTES {
            return Err(ChunkReadingError::IoError(std::io::Error::from(
                std::io::ErrorKind::UnexpectedEof,
            )));
        }
        let mut header = &raw[..CHUNK_FRAME_HEADER_BYTES];
        let uncompressed_len = header.get_u32() as usize;
        let expected_checksum = header.get_u64();
        if uncompressed_len > MAX_DECOMPRESSED_CHUNK_BYTES {
            return Err(ChunkReadingError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("pump chunk uncompressed length {uncompressed_len} exceeds limit"),
            )));
        }

        let decompressed =
            zrip::decompress_with_limit(&raw[CHUNK_FRAME_HEADER_BYTES..], uncompressed_len)
                .map_err(|e| ChunkReadingError::IoError(std::io::Error::other(e)))?;
        if decompressed.len() != uncompressed_len || xxh64(&decompressed, 0) != expected_checksum {
            return Err(ChunkReadingError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "pump chunk checksum or length mismatch",
            )));
        }
        Ok(decompressed.into())
    }

    fn encode_chunk(nbt: Bytes, _config: &()) -> Result<Bytes, ChunkWritingError> {
        if nbt.len() > MAX_DECOMPRESSED_CHUNK_BYTES {
            return Err(ChunkWritingError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "pump chunk exceeds decompressed size limit",
            )));
        }
        let checksum = xxh64(&nbt, 0);
        let mut out = Vec::with_capacity(CHUNK_FRAME_HEADER_BYTES);
        out.put_u32(nbt.len() as u32);
        out.put_u64(checksum);
        zstd::compress_append(&nbt, &mut out)
            .map_err(|e| ChunkWritingError::IoError(std::io::Error::other(e)))?;
        Ok(out.into())
    }

    fn serialize_chunk<D: SingleChunkDataSerializer>(
        chunk: &D,
    ) -> Result<Bytes, ChunkSerializingError> {
        chunk.to_pump_bytes()
    }

    fn stage_chunk(&mut self, index: usize, chunk: Bytes) {
        self.staged.insert(index, chunk);
    }

    fn has_staged(&self) -> bool {
        !self.staged.is_empty()
    }

    fn flush(&mut self, sync: bool) -> std::io::Result<()> {
        self.flush_with_sync(sync, File::sync_data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn noise(seed: u64, len: usize) -> Bytes {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    fn assert_no_overlap(region: &PumpFile) {
        let mut taken = vec![false; region.used_sectors.end() as usize];
        for index in 0..CHUNK_COUNT {
            let offset = region.offsets[index];
            let len = region.lengths[index];
            if offset == 0 {
                continue;
            }
            for sector in offset..offset + sector_count(len) {
                assert!(sector >= HEADER_SECTORS, "chunk inside the header");
                assert!(!taken[sector as usize], "sector {sector} used twice");
                taken[sector as usize] = true;
            }
        }
    }

    #[test]
    fn pump_file_roundtrip() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("r.0.0.pump");

        let mut pump_file = PumpFile::open(&file_path, Vector2::new(0, 0)).unwrap();
        let nbt = Bytes::from_static(&[1, 2, 3]);
        pump_file.stage_chunk(0, PumpFile::encode_chunk(nbt.clone(), &()).unwrap());
        pump_file.flush(false).unwrap();

        let read_file = PumpFile::open(&file_path, Vector2::new(0, 0)).unwrap();
        let raw = read_file.read_chunk(0).unwrap().unwrap();
        assert_eq!(PumpFile::decode_chunk(raw).unwrap(), nbt);
        assert!(read_file.read_chunk(1).unwrap().is_none());
    }

    #[test]
    fn corrupt_chunk_payload_fails_checksum() {
        let payload = Bytes::from(vec![42u8; 256]);
        let mut encoded = PumpFile::encode_chunk(payload, &()).unwrap().to_vec();
        encoded[4] ^= 0xFF;
        assert!(PumpFile::decode_chunk(encoded.into()).is_err());
    }

    #[test]
    fn decodes_chunks_written_by_ruzstd() {
        // Written by ruzstd 0.9.1 `CompressionLevel::Fastest`, which saved
        // pump chunks before zrip. Its frames have no content size.
        const RECORD: [u8; 200] = [
            0x00, 0x00, 0x05, 0x06, 0x6d, 0xdd, 0xa6, 0x90, 0x39, 0x8b, 0x97, 0x10, 0x28, 0xb5,
            0x2f, 0xfd, 0x00, 0x38, 0x9d, 0x05, 0x00, 0xac, 0x04, 0x00, 0x7b, 0x78, 0x3a, 0x30,
            0x2c, 0x69, 0x64, 0x3a, 0x22, 0x6d, 0x69, 0x6e, 0x65, 0x63, 0x72, 0x61, 0x66, 0x74,
            0x3a, 0x73, 0x74, 0x6f, 0x6e, 0x65, 0x22, 0x7d, 0x7b, 0x78, 0x3a, 0x31, 0x32, 0x33,
            0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x31, 0x31, 0x31, 0x31, 0x35, 0x31, 0x31, 0x31,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x35, 0x32, 0x32, 0x32, 0x32, 0x33, 0x33, 0x33, 0x33,
            0x33, 0x35, 0x33, 0x33, 0x33, 0x33, 0x34, 0x34, 0x34, 0x34, 0x34, 0x35, 0x34, 0x34,
            0x2f, 0xa8, 0xc1, 0xe9, 0xee, 0x7f, 0x07, 0x11, 0x8c, 0x20, 0x0c, 0x06, 0x74, 0x3f,
            0x11, 0xfc, 0x7f, 0x42, 0x00, 0xb7, 0x1f, 0x39, 0x4c, 0x1c, 0xaa, 0x73, 0x69, 0x36,
            0x14, 0xd4, 0x50, 0x68, 0xa8, 0x33, 0x34, 0x19, 0xde, 0x92, 0x2c, 0xbf, 0xd2, 0x2a,
            0x75, 0xab, 0x85, 0x12, 0x4e, 0x02, 0x26, 0x55, 0x52, 0x24, 0xf1, 0xc1, 0x1e, 0xd8,
            0xc1, 0x1c, 0x8c, 0x4e, 0xd4, 0x80, 0x0c, 0xc2, 0x80, 0x5d, 0x90, 0x05, 0x8c, 0x08,
            0x88, 0x7d, 0x58, 0x0e, 0xa3, 0xc7, 0x61, 0xd8, 0x85, 0x51, 0x98, 0x84, 0x3d, 0xc2,
            0xde, 0x96, 0xa6, 0x7c, 0xee, 0xfc, 0x88, 0x02, 0x7b, 0xb5, 0x8c, 0x82, 0xef, 0xaa,
            0xb7, 0x13, 0xa0, 0x0a,
        ];
        let expected: Vec<u8> = (0..48)
            .flat_map(|i| format!("{{x:{i},id:\"minecraft:stone\"}}").into_bytes())
            .collect();
        let decoded = PumpFile::decode_chunk(Bytes::from_static(&RECORD)).unwrap();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn a_chunk_pointing_into_the_header_is_skipped() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("r.0.0.pump");

        let mut header = Vec::with_capacity(HEADER_BYTES + SECTOR_BYTES);
        header.put_slice(&SIGNATURE);
        header.resize(SECTOR_BYTES, 0);
        header.put_u32(HEADER_SECTORS - 1);
        header.put_u32(16);
        header.resize(HEADER_BYTES + SECTOR_BYTES, 0);
        std::fs::write(&file_path, header).unwrap();

        let region = PumpFile::open(&file_path, Vector2::new(0, 0)).unwrap();
        assert!(region.read_chunk(0).unwrap().is_none());
    }

    #[test]
    fn sync_failure_keeps_live_sectors_allocated_for_retry() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.0.0.pump");
        let mut region = PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        region.stage_chunk(
            0,
            PumpFile::encode_chunk(Bytes::from(vec![1; 64]), &()).unwrap(),
        );
        region.flush(false).unwrap();
        let expected = Bytes::from(vec![2; 64]);
        region.stage_chunk(0, PumpFile::encode_chunk(expected.clone(), &()).unwrap());

        assert!(
            region
                .flush_with_sync(true, |_| Err(std::io::Error::other("sync failed")))
                .is_err()
        );
        assert!(region.has_staged());
        region.flush(false).unwrap();
        region.stage_chunk(
            1,
            PumpFile::encode_chunk(Bytes::from(vec![3; 64]), &()).unwrap(),
        );
        region.flush(false).unwrap();

        let reopened = PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        assert_eq!(
            PumpFile::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap(),
            expected
        );
        assert_no_overlap(&reopened);
    }

    #[test]
    fn rewritten_chunks_reuse_sectors_and_survive_reopening() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.-1.2.pump");
        let mut expected = vec![None; CHUNK_COUNT];
        let mut region = PumpFile::open(&path, Vector2::new(-1, 2)).unwrap();

        for round in 0..6u64 {
            for index in (0..CHUNK_COUNT).step_by(37) {
                let len = 100 + ((index as u64 * 7919 + round * 104_729) % 4_000) as usize;
                let nbt = noise(index as u64 ^ (round << 32), len);
                region.stage_chunk(index, PumpFile::encode_chunk(nbt.clone(), &()).unwrap());
                expected[index] = Some(nbt);
            }
            region.flush(false).unwrap();
            assert_no_overlap(&region);
        }
        let file_len = std::fs::metadata(&path).unwrap().len();

        let reopened = PumpFile::open(&path, Vector2::new(-1, 2)).unwrap();
        for (index, nbt) in expected.iter().enumerate() {
            let read = reopened
                .read_chunk(index)
                .unwrap()
                .map(|raw| PumpFile::decode_chunk(raw).unwrap());
            assert_eq!(read.as_ref(), nbt.as_ref(), "chunk {index}");
        }
        let live: u64 = expected.iter().flatten().map(|nbt| nbt.len() as u64).sum();
        assert!(
            file_len < live * 3,
            "file {file_len} bytes for {live} live bytes"
        );
    }

    #[test]
    fn oversized_replacement_preserves_readable_chunk() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.0.0.pump");
        let open = || PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        let mut region = open();
        let mut replace = |bytes| {
            let encoded = PumpFile::encode_chunk(bytes, &())?;
            region.stage_chunk(0, encoded);
            region.flush(true).map_err(ChunkWritingError::IoError)
        };
        let payload = Bytes::from(vec![7; MAX_DECOMPRESSED_CHUNK_BYTES + 1]);
        let limit = payload.slice(..MAX_DECOMPRESSED_CHUNK_BYTES);
        replace(limit.clone()).unwrap();
        assert!(
            matches!(replace(payload), Err(ChunkWritingError::IoError(error)) if error.kind() == std::io::ErrorKind::InvalidInput)
        );
        assert!(!region.has_staged());
        drop(region);
        let raw = open().read_entity_chunk(0).unwrap().unwrap();
        assert_eq!(PumpFile::decode_chunk(raw).unwrap(), limit);
    }

    #[test]
    fn sync_restores_partial_delete_header_without_staged_chunks() {
        for invalid in [true, false] {
            let dir = TempDir::new().unwrap();
            let path = dir.path().join("r.0.0.pump");
            let open = || PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
            let encode = |value| PumpFile::encode_chunk(Bytes::from(vec![value]), &()).unwrap();
            let mut region = open();
            region.stage_chunk(0, encode(1));
            region.flush(true).unwrap();
            drop(region);
            let mut original = std::fs::read(&path).unwrap();
            let start = SECTOR_BYTES;
            if invalid {
                original[start..start + 4].copy_from_slice(&1u32.to_be_bytes());
                std::fs::write(&path, &original).unwrap();
            }
            let mut region = open();
            // Model a prefix reaching disk before the rest of the header write fails.
            let writable = region
                .file
                .replace(std::fs::File::open(&path).unwrap())
                .unwrap();
            super::write_all_at(&writable, &[0; 8], start as u64).unwrap();
            assert!(region.delete_chunk(0).is_err());
            let check = |file: &PumpFile| {
                let result = file.read_entity_chunk(0);
                if invalid {
                    assert!(result.is_err());
                } else {
                    let raw = result.unwrap().unwrap();
                    assert_eq!(PumpFile::decode_chunk(raw).unwrap().as_ref(), &[1]);
                }
            };
            check(&region);
            region.file = Some(writable);
            region.flush(true).unwrap();
            drop(region);
            check(&open());
        }
    }

    #[test]
    fn failed_delete_keeps_the_staged_replacement() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.0.0.pump");
        let open = || PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        let encode = |value| PumpFile::encode_chunk(Bytes::from(vec![value]), &()).unwrap();
        let mut region = open();
        region.stage_chunk(0, encode(1));
        region.flush(true).unwrap();
        region.stage_chunk(0, encode(2));
        let writable = region.file.replace(std::fs::File::open(&path).unwrap());
        assert!(region.flush(true).is_err());
        assert!(region.delete_chunk(0).is_err());
        let check = |file: &PumpFile| {
            let raw = file.read_entity_chunk(0).unwrap().unwrap();
            assert_eq!(PumpFile::decode_chunk(raw).unwrap().as_ref(), &[2]);
        };
        check(&region);
        region.file = writable;
        region.flush(true).unwrap();
        drop(region);
        check(&open());
    }

    #[test]
    fn overlapping_entries_keep_the_surviving_record() {
        for delete in [false, true] {
            let dir = TempDir::new().unwrap();
            let path = dir.path().join("r.0.0.pump");
            let open = || PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
            let encode = |value| PumpFile::encode_chunk(Bytes::from(vec![value]), &()).unwrap();
            let mut initial = open();
            initial.stage_chunk(0, encode(1));
            initial.flush(true).unwrap();
            drop(initial);
            let mut bytes = std::fs::read(&path).unwrap();
            bytes.copy_within(SECTOR_BYTES..SECTOR_BYTES + 8, SECTOR_BYTES + 8);
            std::fs::write(&path, bytes).unwrap();
            let mut region = open();
            assert!(region.read_entity_chunk(1).unwrap().is_some());
            if delete {
                assert!(region.delete_chunk(1).unwrap());
            } else {
                region.stage_chunk(1, encode(2));
                region.flush(true).unwrap();
            }
            region.stage_chunk(2, encode(3));
            region.flush(true).unwrap();
            drop(region);
            let reopened = open();
            let raw = reopened.read_entity_chunk(0).unwrap().unwrap();
            assert_eq!(PumpFile::decode_chunk(raw).unwrap().as_ref(), &[1]);
            assert_eq!(reopened.read_entity_chunk(1).unwrap().is_none(), delete);
        }
    }

    #[test]
    fn growth_never_revives_a_malformed_sibling() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.0.0.pump");
        let open = || PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        let payload = Bytes::from_static(&[1, 2, 3]);
        let encoded = PumpFile::encode_chunk(payload.clone(), &()).unwrap();
        let mut header = vec![0; HEADER_BYTES];
        header[..SIGNATURE.len()].copy_from_slice(&SIGNATURE);
        header[SECTOR_BYTES..SECTOR_BYTES + 4].copy_from_slice(&HEADER_SECTORS.to_be_bytes());
        header[SECTOR_BYTES + 4..SECTOR_BYTES + 8]
            .copy_from_slice(&(encoded.len() as u32).to_be_bytes());
        std::fs::write(&path, header).unwrap();
        let mut region = open();
        assert!(region.read_entity_chunk(0).is_err());
        region.stage_chunk(1, encoded.clone());
        region.stage_chunk(2, encoded);
        region.flush(true).unwrap();
        drop(region);
        let mut reopened = open();
        assert!(reopened.read_entity_chunk(0).is_err());
        assert!(reopened.delete_chunk(0).unwrap());
        reopened.stage_chunk(
            3,
            PumpFile::encode_chunk(Bytes::from_static(&[4]), &()).unwrap(),
        );
        reopened.flush(true).unwrap();
        drop(reopened);
        let saved = open();
        assert!(saved.read_entity_chunk(0).unwrap().is_none());
        for index in [1, 2] {
            let raw = saved.read_entity_chunk(index).unwrap().unwrap();
            assert_eq!(PumpFile::decode_chunk(raw).unwrap(), payload);
        }
    }

    #[test]
    fn malformed_entry_retirement() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.0.0.pump");
        let mut header = vec![0; HEADER_BYTES];
        header[..SIGNATURE.len()].copy_from_slice(&SIGNATURE);
        for entry in header[SECTOR_BYTES..]
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .take(3)
        {
            entry[..4].copy_from_slice(&1u32.to_be_bytes());
            entry[4..].copy_from_slice(&16u32.to_be_bytes());
        }
        std::fs::write(&path, header).unwrap();
        let open = || PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        let mut region = open();
        assert!(region.read_entity_chunk(0).is_err());
        region.stage_chunk(
            0,
            PumpFile::encode_chunk(Bytes::from_static(&[1, 2, 3]), &()).unwrap(),
        );
        let staged = region.read_entity_chunk(0).unwrap().unwrap();
        assert_eq!(PumpFile::decode_chunk(staged).unwrap().as_ref(), &[1, 2, 3]);
        assert!(region.read_entity_chunk(1).is_err());
        region.flush(false).unwrap();
        assert!(region.read_entity_chunk(0).unwrap().is_some());
        assert!(region.delete_chunk(0).unwrap());
        assert!(region.delete_chunk(1).unwrap());
        drop(region);
        let reopened = open();
        for i in [0, 1] {
            assert!(reopened.read_entity_chunk(i).unwrap().is_none());
        }
        assert!(reopened.read_entity_chunk(2).is_err());
    }
}
