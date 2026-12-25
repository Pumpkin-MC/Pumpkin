use pumpkin_nbt::compound::NbtCompound;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::create_dir_all;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use tracing::error;
use uuid::Uuid;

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
        #[cfg(unix)]
        let embedded = data
            .get_compound("RootVehicle")
            .and_then(|root| root.get_compound("Entity"))
            .is_some();
        let bytes = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(data)
            .map_err(|error| PlayerDataError::Nbt(error.to_string()))?;
        // Never block the simulation thread taking a snapshot on compression or I/O.
        let mut committed = self
            .committed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.generation > *committed {
            crate::chunk::io::write_file_atomically(&self.path, &bytes, true)?;
            *committed = self.generation;
            // The live vehicle can be retired once the rename is durable.
            #[cfg(unix)]
            if embedded && let Some(parent) = self.path.parent() {
                std::fs::File::open(parent)?.sync_all()?;
            }
            committed_snapshot();
        }
        Ok(())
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
        if self.is_save_enabled() {
            let path = self.get_player_data_path(uuid);
            for record in [&path, &path.with_extension("dat_old")] {
                let bytes = match std::fs::read(record) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                };
                match pumpkin_nbt::nbt_compress::read_gzip_compound_tag(io::Cursor::new(&bytes)) {
                    Ok(data) => return Ok((true, data)),
                    Err(error) => error!("Failed to decode {}: {error}", record.display()),
                }
                if record == &path {
                    self.preserve_corrupt_record(uuid, &bytes)?;
                }
            }
        }
        Ok((false, NbtCompound::new()))
    }

    /// Login can read the same damaged record several times. Preserve each
    /// distinct payload once, without overwriting an earlier archive.
    fn preserve_corrupt_record(&self, uuid: &Uuid, bytes: &[u8]) -> io::Result<()> {
        // The atomic writer uses a fixed sibling temp path. Only damaged
        // records need serialization, including across storage instances.
        static ARCHIVE_WRITES: Mutex<()> = Mutex::new(());
        let digest =
            Sha256::digest(bytes)
                .iter()
                .fold(String::with_capacity(64), |mut text, byte| {
                    use std::fmt::Write;
                    let _ = write!(text, "{byte:02x}");
                    text
                });
        let archive = self
            .data_path
            .join(format!("{uuid}_corrupted_{digest}.dat"));
        let _guard = ARCHIVE_WRITES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match std::fs::read(&archive) {
            Ok(existing) if existing == bytes => return Ok(()),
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
        crate::chunk::io::write_file_atomically(&archive, bytes, true)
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

    pub fn save_player_data(&self, uuid: &Uuid, data: NbtCompound) -> Result<(), PlayerDataError> {
        self.begin_save(*uuid)
            .map_or(Ok(()), |save| save.write(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
