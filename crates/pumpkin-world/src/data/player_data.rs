use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use pumpkin_nbt::{
    Nbt, NbtCompound,
    deserializer::{NbtReadHelper, NbtReadHelperJava},
    nbt_compress::MAX_COMPOUND_BYTES,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::create_dir_all;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use tracing::error;
use uuid::Uuid;

// Leave headroom for gzip framing and incompressible DEFLATE blocks.
const MAX_RECORD_BYTES: u64 = MAX_COMPOUND_BYTES + 1024 * 1024;

fn read_record(path: &std::path::Path) -> io::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    check_record_size(file.metadata()?.len())?;
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    check_record_size(bytes.len() as u64)?;
    Ok(bytes)
}

fn check_record_size(size: u64) -> io::Result<()> {
    if size > MAX_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized compressed player record",
        ));
    }
    Ok(())
}

fn sync_parent(path: &std::path::Path) -> io::Result<()> {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn optional_record(path: &std::path::Path) -> io::Result<Option<Vec<u8>>> {
    match read_record(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn decode_record(bytes: &[u8]) -> io::Result<Option<NbtCompound>> {
    // A truncated prefix can still contain a complete root. Distinguish an
    // oversized save from corruption before considering a backup.
    let mut raw = Vec::new();
    if GzDecoder::new(bytes)
        .take(MAX_COMPOUND_BYTES + 1)
        .read_to_end(&mut raw)
        .is_err()
    {
        return Ok(None);
    }
    if raw.len() as u64 > MAX_COMPOUND_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized player data",
        ));
    }
    let mut reader = NbtReadHelperJava::new(io::Cursor::new(raw));
    match Nbt::read(&mut reader) {
        Ok(nbt) => Ok(Some(nbt.root_tag)),
        // Older writers could save valid data beyond the reader's limits.
        // Falling back would discard the current inventory and vehicle owner.
        Err(
            error @ (pumpkin_nbt::Error::LargeLength(_) | pumpkin_nbt::Error::MaxDepthExceeded),
        ) => Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(_) => Ok(None),
    }
}

// Check the same limit before compression. Even a small gzip file can
// contain a RootVehicle that makes the player record unreadable on login.
fn encode_record(data: NbtCompound) -> Result<Vec<u8>, PlayerDataError> {
    let raw = Nbt::from(data)
        .try_write()
        .map_err(|error| PlayerDataError::Nbt(error.to_string()))?;
    if raw.len() as u64 > MAX_COMPOUND_BYTES {
        return Err(PlayerDataError::TooLarge);
    }
    // The writer accepts larger collections than the login reader. Walk
    // the encoded root with the reader's limits without building a second tree.
    let mut reader = NbtReadHelperJava::new(io::Cursor::new(raw.as_ref()));
    reader
        .skip_u8()
        .and_then(|()| reader.skip_string())
        .and_then(|()| NbtCompound::skip_content(&mut reader))
        .map_err(|error| PlayerDataError::Nbt(error.to_string()))?;
    if reader.reader().position() != raw.len() as u64 {
        return Err(PlayerDataError::Nbt(
            "Invalid player compound length".into(),
        ));
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw)?;
    let bytes = encoder.finish()?;
    check_record_size(bytes.len() as u64)?;
    Ok(bytes)
}

struct VehicleBackup {
    bytes: Vec<u8>,
    digest: [u8; 32],
}

// Admission and publication must agree on whether a Java backup can be
// fenced. Never change ownership while merely checking a login.
fn backup_to_fence(path: &std::path::Path) -> io::Result<Option<VehicleBackup>> {
    let Some(backup) = optional_record(&path.with_extension("dat_old"))? else {
        return Ok(None);
    };
    let digest: [u8; 32] = Sha256::digest(&backup).into();
    let marker = optional_record(&path.with_extension("backup-vehicle"));
    // A previously fenced backup need not be inflated on every autosave.
    if matches!(&marker, Ok(Some(saved)) if saved.as_slice() == digest)
        || decode_record(&backup)?.is_none_or(|data| data.get_compound("RootVehicle").is_none())
    {
        return Ok(None);
    }
    // Only a vehicle-bearing backup needs a readable ownership marker.
    marker?;
    Ok(Some(VehicleBackup {
        bytes: backup,
        digest,
    }))
}

/// Login can read the same damaged record several times. Preserve each
/// distinct payload once, without overwriting an earlier archive.
fn preserve_record(path: &std::path::Path, bytes: &[u8], label: &str) -> io::Result<()> {
    preserve_record_with_sync(path, bytes, label, sync_parent)
}

fn preserve_record_with_sync(
    path: &std::path::Path,
    bytes: &[u8],
    label: &str,
    sync: impl FnOnce(&std::path::Path) -> io::Result<()>,
) -> io::Result<()> {
    // The atomic writer uses a fixed sibling temp path. Only damaged
    // records need serialization, including across storage instances.
    static ARCHIVE_WRITES: Mutex<()> = Mutex::new(());
    let digest = Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut text, byte| {
            use std::fmt::Write;
            let _ = write!(text, "{byte:02x}");
            text
        });
    let uuid = path.file_stem().unwrap_or_default().to_string_lossy();
    let archive = path.with_file_name(format!("{uuid}_{label}_{digest}.dat"));
    let _guard = ARCHIVE_WRITES
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match read_record(&archive) {
        // A previous rename may have succeeded before the directory sync failed.
        Ok(existing) if existing == bytes => return sync(&archive),
        // Earlier direct writes could leave only a prefix after a crash.
        Ok(existing) if bytes.starts_with(&existing) => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unexpected contents in player data archive",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    crate::chunk::io::write_file_atomically(&archive, bytes, true)?;
    sync(&archive)
}

#[derive(Default)]
struct SaveOrder {
    pending: usize,
    issued: u64,
    committed: Arc<Mutex<u64>>,
}

type PendingSaves = Arc<Mutex<HashMap<Uuid, SaveOrder>>>;

/// Reserves the order of a snapshot before its potentially delayed disk write.
pub struct PlayerSave {
    uuid: Uuid,
    path: PathBuf,
    pending: PendingSaves,
    committed: Arc<Mutex<u64>>,
    generation: u64,
}

impl PlayerSave {
    pub fn write(self, data: NbtCompound) -> Result<(), PlayerDataError> {
        self.write_and_commit(data, || {})
    }

    /// Publish ownership in the same order as the atomic file replacements.
    /// The callback may finalize recovery files for this UUID, but must not acquire gameplay locks.
    pub fn write_and_commit(
        self,
        data: NbtCompound,
        committed_snapshot: impl FnOnce(),
    ) -> Result<(), PlayerDataError> {
        self.publish_if(data, |publish| {
            publish()??;
            committed_snapshot();
            Ok(())
        })
    }

    /// The caller validates its snapshot after staging and may decline publication.
    /// The per-player order lock covers both the rename and the ownership decision.
    pub fn publish_visible(
        self,
        data: NbtCompound,
        visible: impl FnOnce(),
    ) -> Result<(), PlayerDataError> {
        self.decide_publication(data, |publish| publish()?, visible)
    }

    /// The outer result reports rename failure. The inner result reports
    /// directory sync failure after the new generation became visible.
    pub fn publish_if(
        &self,
        data: NbtCompound,
        decide: impl FnOnce(&mut dyn FnMut() -> io::Result<io::Result<()>>) -> io::Result<()>,
    ) -> Result<(), PlayerDataError> {
        self.decide_publication(data, decide, || {})
    }

    fn decide_publication(
        &self,
        data: NbtCompound,
        decide: impl FnOnce(&mut dyn FnMut() -> io::Result<io::Result<()>>) -> io::Result<()>,
        visible: impl FnOnce(),
    ) -> Result<(), PlayerDataError> {
        let mut visible = Some(visible);
        let bytes = encode_record(data)?;
        let mut committed = self
            .committed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.generation <= *committed {
            return Ok(());
        }
        self.invalidate_backup_vehicle()?;
        let temp = crate::chunk::io::stage_file(&self.path, &bytes, true)?;
        let result = decide(&mut || {
            std::fs::rename(&temp, &self.path)?;
            *committed = self.generation;
            if let Some(visible) = visible.take() {
                visible();
            }
            Ok(sync_parent(&self.path))
        });
        if *committed != self.generation {
            let _ = std::fs::remove_file(temp);
        }
        result.map_err(Into::into)
    }

    // Java owns .dat_old. Remember exactly which backup a Pumpkin write
    // superseded, leaving all other fields and later Java backups usable.
    fn invalidate_backup_vehicle(&self) -> io::Result<()> {
        let Some(VehicleBackup {
            bytes: backup,
            digest,
        }) = backup_to_fence(&self.path)?
        else {
            return Ok(());
        };
        let marker = self.path.with_extension("backup-vehicle");
        let primary = optional_record(&self.path)?;
        if primary
            .as_deref()
            .map(decode_record)
            .transpose()?
            .flatten()
            .is_none()
        {
            if let Some(corrupt) = primary {
                preserve_record(&self.path, &corrupt, "corrupted")?;
            }
            crate::chunk::io::write_file_atomically(&self.path, &backup, true)?;
            sync_parent(&self.path)?;
        }
        crate::chunk::io::write_file_atomically(&marker, &digest, true)?;
        sync_parent(&marker)
    }
}

impl Drop for PlayerSave {
    fn drop(&mut self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(order) = pending.get_mut(&self.uuid) {
            order.pending -= 1;
            if order.pending == 0 {
                pending.remove(&self.uuid);
            }
        }
    }
}

/// Manages compressed player snapshots, ordered independently per player.
pub struct PlayerDataStorage {
    /// Path to the directory where player data is stored
    data_path: PathBuf,
    /// Whether player data saving is enabled
    save_enabled: bool,
    pending: PendingSaves,
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerDataError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("NBT error: {0}")]
    Nbt(String),
    #[error("Player record exceeds the uncompressed NBT limit")]
    TooLarge,
}

impl PlayerDataStorage {
    /// Creates a new `PlayerDataStorage` with the specified data path and cache expiration time.
    pub fn new(data_path: impl Into<PathBuf>, enabled: bool) -> Self {
        let path = data_path.into();
        if !path.exists()
            && let Err(e) = create_dir_all(&path)
        {
            error!(
                "Failed to create player data directory at {}: {e}",
                path.display()
            );
        }

        Self {
            data_path: path,
            save_enabled: enabled,
            pending: PendingSaves::default(),
        }
    }

    #[must_use]
    pub const fn get_data_path(&self) -> &PathBuf {
        &self.data_path
    }

    #[must_use]
    pub const fn is_save_enabled(&self) -> bool {
        self.save_enabled
    }

    pub const fn set_save_enabled(&mut self, enabled: bool) {
        self.save_enabled = enabled;
    }

    /// Returns the path for a player's data file based on their UUID.
    #[must_use]
    pub fn get_player_data_path(&self, uuid: &Uuid) -> PathBuf {
        self.get_data_path().join(format!("{uuid}.dat"))
    }

    /// Try the primary record and then an existing Java backup. Only a
    /// missing or malformed record permits fallback. A disk error must not
    /// start a default session that can replace an unreadable save.
    pub fn load_player_data(&self, uuid: &Uuid) -> Result<(bool, NbtCompound), PlayerDataError> {
        Ok(self
            .selected_record(uuid)?
            .map_or_else(|| (false, NbtCompound::new()), |(data, _)| (true, data)))
    }

    fn selected_record(&self, uuid: &Uuid) -> io::Result<Option<(NbtCompound, Vec<u8>)>> {
        if self.is_save_enabled() {
            let path = self.get_player_data_path(uuid);
            for record in [&path, &path.with_extension("dat_old")] {
                let bytes = match read_record(record) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if let Some(mut data) = decode_record(&bytes)? {
                    if record == &path {
                        // A healthy primary must not admit a player whose next
                        // save would fail on an unreadable backup.
                        backup_to_fence(&path).map_err(|error| {
                            io::Error::new(
                                error.kind(),
                                format!(
                                    "Cannot verify backup or ownership marker for {}: {error}",
                                    path.display()
                                ),
                            )
                        })?;
                    } else if data.get_compound("RootVehicle").is_some()
                        && optional_record(&path.with_extension("backup-vehicle"))?.as_deref()
                            == Some(Sha256::digest(&bytes).as_ref())
                    {
                        data.child_tags.remove("RootVehicle");
                    }
                    return Ok(Some((data, bytes)));
                }
                error!("Failed to decode {}", record.display());
                if record == &path {
                    preserve_record(&path, &bytes, "corrupted")?;
                }
            }
        }
        Ok(None)
    }

    pub fn archive_vehicle(&self, uuid: Uuid) -> io::Result<()> {
        self.prepare_vehicle_archive(uuid)?()
    }

    /// Capture the login source before pruning changes its retirement list.
    pub fn prepare_vehicle_archive(
        &self,
        uuid: Uuid,
    ) -> io::Result<impl FnOnce() -> io::Result<()> + use<>> {
        let (data, bytes) = self
            .selected_record(&uuid)?
            .ok_or_else(|| io::Error::other("Missing vehicle record"))?;
        if data.get_compound("RootVehicle").is_none() {
            return Err(io::Error::other("Vehicle source changed before archival"));
        }
        let path = self.get_player_data_path(&uuid);
        Ok(move || preserve_record(&path, &bytes, "vehicle"))
    }

    pub fn archive_dismount<'a>(
        &self,
        uuid: Uuid,
        trees: impl Iterator<Item = &'a NbtCompound>,
    ) -> io::Result<()> {
        let path = self.get_player_data_path(&uuid);
        if let Some((data, bytes)) = self.selected_record(&uuid)?
            && data.get_compound("RootVehicle").is_some()
        {
            preserve_record(&path, &bytes, "vehicle")?;
        }
        for tree in trees {
            let bytes = encode_record(tree.clone()).map_err(io::Error::other)?;
            preserve_record(&path, &bytes, "dismount")?;
        }
        Ok(())
    }

    /// Inspect primaries without creating archives or promoting backups during startup.
    pub fn visit_primaries(
        &self,
        mut visit: impl FnMut(Uuid, NbtCompound) -> io::Result<()>,
    ) -> io::Result<()> {
        for entry in std::fs::read_dir(&self.data_path)? {
            let path = entry?.path();
            if path
                .extension()
                .is_none_or(|ext| !ext.eq_ignore_ascii_case("dat"))
            {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            // Only a primary reachable by the login path may claim a vehicle.
            let primary = self.get_player_data_path(&id);
            if path != primary
                && (!path.as_os_str().eq_ignore_ascii_case(primary.as_os_str())
                    || !primary.try_exists()?)
            {
                continue;
            }
            let read = || decode_record(&read_record(&primary)?);
            if let Some(data) = read()
                .or_else(|_| read())
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?
            {
                visit(id, data)?;
            }
        }
        Ok(())
    }

    /// Reserve before reading live state, including for synchronous disconnect saves.
    pub fn begin_save(&self, uuid: Uuid) -> Option<PlayerSave> {
        if !self.is_save_enabled() {
            return None;
        }
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let order = pending.entry(uuid).or_default();
        order.pending += 1;
        order.issued += 1;
        Some(PlayerSave {
            uuid,
            path: self.get_player_data_path(&uuid),
            pending: self.pending.clone(),
            generation: order.issued,
            committed: order.committed.clone(),
        })
    }

    /// Record a competing checkpoint on the existing private generation.
    /// This does not supersede a pending inventory save. The dimension writer
    /// keeps that save from capturing its source list until the chunk is staged.
    pub fn record_vehicle_source(&self, player: Uuid, source: NbtCompound) -> io::Result<()> {
        use pumpkin_nbt::tag::NbtTag;
        self.update_vehicle_sources(player, |_, sources| {
            let source = NbtTag::Compound(source);
            if sources.contains(&source) {
                return false;
            }
            sources.push(source);
            true
        })
    }

    /// Edit only the current private tree, under the same ordering lock as publication.
    pub fn update_vehicle_sources(
        &self,
        player: Uuid,
        update: impl FnOnce(&NbtCompound, &mut Vec<pumpkin_nbt::tag::NbtTag>) -> bool,
    ) -> io::Result<()> {
        use pumpkin_nbt::tag::NbtTag;
        let order = self
            .begin_save(player)
            .ok_or_else(|| io::Error::other("Player saving disabled"))?;
        let _guard = order.committed.try_lock().map_err(|_| {
            io::Error::new(io::ErrorKind::WouldBlock, "Player publication in progress")
        })?;
        // A failed first logout can reserve a UUID without ever writing a
        // private tree. A visible player-only rename may still need a sync.
        let Some(bytes) = optional_record(&order.path)? else {
            return sync_parent(&order.path);
        };
        let mut data =
            decode_record(&bytes)?.ok_or_else(|| io::Error::other("Unreadable vehicle owner"))?;
        let Some(NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle") else {
            return sync_parent(&order.path);
        };
        if root.get_bool("PumpkinOwned") != Some(true) || root.get_compound("Entity").is_none() {
            return sync_parent(&order.path);
        }
        let mut sources = match root.child_tags.remove("PumpkinRetire") {
            None => Vec::new(),
            Some(NbtTag::List(values)) => values,
            _ => return Err(io::Error::other("Invalid vehicle sources")),
        };
        if update(root, &mut sources) {
            if !sources.is_empty() {
                root.put_list("PumpkinRetire", sources);
            }
            let bytes = encode_record(data).map_err(io::Error::other)?;
            crate::chunk::io::write_file_atomically(&order.path, &bytes, true)?;
        }
        sync_parent(&order.path)
    }

    pub fn save_player_data(&self, uuid: &Uuid, data: NbtCompound) -> Result<(), PlayerDataError> {
        self.begin_save(*uuid)
            .map_or(Ok(()), |save| save.write(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_archive_retries_failed_directory_sync() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("player.dat");
        let bytes = b"damaged record";
        for _ in 0..2 {
            let result = preserve_record_with_sync(&path, bytes, "broken", |archive| {
                assert_eq!(std::fs::read(archive)?, bytes);
                Err(io::Error::other("directory sync failed"))
            });
            assert!(result.is_err());
        }
        preserve_record(&path, bytes, "broken")?;
        assert_eq!(directory.path().read_dir()?.count(), 1);
        Ok(())
    }

    #[test]
    fn only_a_vehicle_backup_requires_a_readable_marker() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = tempfile::tempdir()?;
        let storage = PlayerDataStorage::new(directory.path(), true);
        let id = Uuid::new_v4();
        let path = storage.get_player_data_path(&id);
        std::fs::create_dir(path.with_extension("backup-vehicle"))?;
        let backup = path.with_extension("dat_old");
        let mut old = NbtCompound::new();
        old.put_int("Score", 7);
        std::fs::write(&backup, encode_record(old.clone())?)?;
        assert_eq!(storage.load_player_data(&id)?.1, old);
        old.put_compound("RootVehicle", NbtCompound::new());
        std::fs::write(&backup, encode_record(old)?)?;
        assert!(storage.load_player_data(&id).is_err());
        Ok(())
    }

    #[test]
    fn backup_vehicle_is_fenced_even_after_interrupted_promotion()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let storage = PlayerDataStorage::new(directory.path(), true);
        let id = Uuid::new_v4();
        let path = storage.get_player_data_path(&id);
        let backup = path.with_extension("dat_old");
        let mut old = NbtCompound::new();
        old.put_int("Score", 7);
        let mut vehicle = NbtCompound::new();
        vehicle.put_uuid("Attach", Uuid::new_v4());
        vehicle.put_compound("Entity", NbtCompound::new());
        old.put_compound("RootVehicle", vehicle);
        let bytes = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(old.clone())?;
        std::fs::write(&backup, &bytes)?;
        assert_eq!(storage.load_player_data(&id)?.1, old);
        // A crash between fallback promotion and recording the backup digest.
        std::fs::write(&path, &bytes)?;
        storage.save_player_data(&id, NbtCompound::new())?;
        std::fs::remove_file(&path)?;
        let reopened = PlayerDataStorage::new(directory.path(), true);
        let (_, recovered) = reopened.load_player_data(&id)?;
        assert_eq!(recovered.get_int("Score"), Some(7));
        assert!(recovered.get("RootVehicle").is_none());
        assert_eq!(std::fs::read(&backup)?, bytes);
        old.put_int("Score", 8);
        std::fs::write(
            &backup,
            pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(old.clone())?,
        )?;
        assert_eq!(reopened.load_player_data(&id)?.1, old);
        Ok(())
    }

    fn inventory(length: usize) -> NbtCompound {
        use pumpkin_nbt::tag::NbtTag;
        let mut custom = NbtCompound::new();
        custom.put("payload", NbtTag::ByteArray(vec![1; length].into()));
        let mut components = NbtCompound::new();
        components.put_compound("minecraft:custom_data", custom);
        let mut item = NbtCompound::new();
        item.put_string("id", "minecraft:diamond".into());
        item.put_int("count", 1);
        item.put_byte("Slot", 0);
        item.put_compound("components", components);
        let mut player = NbtCompound::new();
        player.put_list("Inventory", vec![NbtTag::Compound(item)]);
        player
    }

    #[test]
    fn legacy_inventory_over_reader_limit_blocks_startup_and_login()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let storage = PlayerDataStorage::new(directory.path(), true);
        let id = Uuid::new_v4();
        let path = storage.get_player_data_path(&id);
        let backup = path.with_extension("dat_old");
        // Seed a record from before player writes enforced the reader's limits.
        let original = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(inventory(
            pumpkin_nbt::MAX_ARRAY_LENGTH + 1,
        ))?;
        let stale = encode_record(NbtCompound::new())?;
        std::fs::write(&path, &original)?;
        std::fs::write(&backup, &stale)?;
        let scan = storage.visit_primaries(|_, _| Ok(()));
        let login = storage.load_player_data(&id);
        assert!(matches!(scan, Err(error) if error.kind() == io::ErrorKind::InvalidData));
        assert!(
            matches!(login, Err(PlayerDataError::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
        );
        assert_eq!(std::fs::read(&path)?, original);
        assert_eq!(std::fs::read(&backup)?, stale);
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn player_inventory_array_limit_preserves_the_last_readable_save()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_nbt::MAX_ARRAY_LENGTH;
        let directory = tempfile::tempdir()?;
        let storage = PlayerDataStorage::new(directory.path(), true);
        let id = Uuid::new_v4();
        let path = storage.get_player_data_path(&id);
        storage.save_player_data(&id, inventory(MAX_ARRAY_LENGTH))?;
        let original = std::fs::read(&path)?;
        assert!(
            storage
                .save_player_data(&id, inventory(MAX_ARRAY_LENGTH + 1))
                .is_err()
        );
        assert_eq!(std::fs::read(&path)?, original);
        let reopened = PlayerDataStorage::new(directory.path(), true);
        assert_eq!(
            reopened.load_player_data(&id)?,
            (true, inventory(MAX_ARRAY_LENGTH))
        );
        Ok(())
    }

    #[test]
    fn oversized_backup_blocks_admission_until_inventory_can_be_saved()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let storage = PlayerDataStorage::new(directory.path(), true);
        let id = Uuid::new_v4();
        let path = storage.get_player_data_path(&id);
        let backup = path.with_extension("dat_old");
        let mut player = NbtCompound::new();
        player.put_list("Inventory", Vec::new());
        storage.save_player_data(&id, player.clone())?;
        let original = std::fs::read(&path)?;
        std::fs::File::create(&backup)?.set_len(MAX_RECORD_BYTES + 1)?;
        assert!(
            matches!(storage.load_player_data(&id),Err(PlayerDataError::Io(error)) if error.kind()==io::ErrorKind::InvalidData)
        );
        assert_eq!(std::fs::read(&path)?, original);
        assert_eq!(backup.metadata()?.len(), MAX_RECORD_BYTES + 1);

        // Once the backup is repaired the on-foot primary remains authoritative.
        std::fs::write(&backup, encode_record(NbtCompound::new())?)?;
        let (loaded, mut data) = storage.load_player_data(&id)?;
        assert!(loaded);
        assert_eq!(data, player);
        let mut item = NbtCompound::new();
        item.put_string("id", "minecraft:diamond".into());
        item.put_int("count", 1);
        item.put_byte("Slot", 0);
        data.put_list("Inventory", vec![pumpkin_nbt::tag::NbtTag::Compound(item)]);
        storage.save_player_data(&id, data.clone())?;
        let reopened = PlayerDataStorage::new(directory.path(), true);
        assert_eq!(reopened.load_player_data(&id)?, (true, data));
        Ok(())
    }

    #[test]
    fn oversized_inflated_player_record_does_not_load_a_valid_prefix() -> io::Result<()> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        // A complete empty root followed by padding can otherwise decode successfully.
        encoder.write_all(&[10, 0, 0, 0])?;
        io::copy(
            &mut io::repeat(0).take(MAX_COMPOUND_BYTES - 3),
            &mut encoder,
        )?;
        assert_eq!(
            decode_record(&encoder.finish()?).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }

    #[test]
    fn oversized_player_records_never_fall_back_or_replace_the_archive()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let storage = PlayerDataStorage::new(directory.path(), true);
        let id = Uuid::new_v4();
        let path = storage.get_player_data_path(&id);
        check_record_size(MAX_RECORD_BYTES)?;
        for record in [&path, &path.with_extension("dat_old")] {
            std::fs::File::create(record)?.set_len(MAX_RECORD_BYTES + 1)?;
            assert!(
                matches!(storage.load_player_data(&id), Err(PlayerDataError::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
            );
            assert_eq!(record.metadata()?.len(), MAX_RECORD_BYTES + 1);
            std::fs::remove_file(record)?;
        }
        preserve_record(&path, b"broken", "corrupted")?;
        let archive = directory
            .path()
            .read_dir()?
            .next()
            .ok_or("missing archive")??
            .path();
        std::fs::File::create(&archive)?.set_len(MAX_RECORD_BYTES + 1)?;
        assert_eq!(
            preserve_record(&path, b"broken", "corrupted")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(archive.metadata()?.len(), MAX_RECORD_BYTES + 1);
        Ok(())
    }

    #[test]
    fn delayed_autosave_cannot_replace_disconnect_attachment()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let storage = PlayerDataStorage::new(directory.path(), true);
        let uuid = Uuid::new_v4();
        let stale = storage.begin_save(uuid).ok_or("missing autosave")?;
        let mut old = NbtCompound::new();
        old.put_string("RootVehicle", "stale".to_owned());
        storage.save_player_data(&uuid, NbtCompound::new())?;
        stale.write(old)?;
        let (loaded, data) = storage.load_player_data(&uuid)?;
        assert!(loaded);
        assert!(data.get("RootVehicle").is_none());
        assert!(
            storage
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        Ok(())
    }
}
