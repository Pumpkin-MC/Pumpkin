use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag};
use std::fs::{self, create_dir_all};
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use tempfile::Builder;
use time::OffsetDateTime;
use tracing::{debug, error, warn};
use uuid::Uuid;

/// Manages the storage and retrieval of player data from disk and memory cache.
///
/// This struct provides functions to load and save player data to/from NBT files,
/// with a memory cache to handle player disconnections temporarily.
pub struct PlayerDataStorage {
    /// Path to the directory where player data is stored
    data_path: PathBuf,
    /// Whether player data saving is enabled
    save_enabled: bool,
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

    fn get_player_data_backup_path(&self, uuid: &Uuid) -> PathBuf {
        self.get_data_path().join(format!("{uuid}.dat_old"))
    }

    /// Loads a player's data file, falling back to the copy kept by the previous save when the
    /// data file is missing or unreadable.
    ///
    /// Returns whether data was found, and the data.
    pub fn load_player_data(&self, uuid: &Uuid) -> Result<(bool, NbtCompound), PlayerDataError> {
        // If player data saving is disabled, return empty data
        if !self.is_save_enabled() {
            return Ok((false, NbtCompound::new()));
        }

        let data_error = match read_player_data_file(&self.get_player_data_path(uuid)) {
            Ok(Some(nbt)) => {
                debug!("Loaded player data for {uuid} from disk");
                return Ok((true, nbt));
            }
            Ok(None) => None,
            Err(e) => {
                error!("Failed to read player data for {uuid}: {e}");
                if matches!(e, PlayerDataError::Nbt(_)) {
                    self.back_up_corrupted_player_data(uuid);
                }
                Some(e)
            }
        };

        match read_player_data_file(&self.get_player_data_backup_path(uuid)) {
            Ok(Some(nbt)) => {
                warn!("Loaded player data for {uuid} from the previous save");
                Ok((true, nbt))
            }
            Ok(None) => data_error.map_or_else(
                || {
                    debug!("No player data file found for {uuid}");
                    Ok((false, NbtCompound::new()))
                },
                Err,
            ),
            Err(e) => {
                error!("Failed to read previous player data for {uuid}: {e}");
                Err(e)
            }
        }
    }

    /// Moves an unreadable data file to a timestamped backup path so the next save cannot rotate
    /// the corrupt file over `<uuid>.dat_old`.
    fn back_up_corrupted_player_data(&self, uuid: &Uuid) {
        let now = OffsetDateTime::now_utc();
        let backup_path = self.get_data_path().join(format!(
            "{uuid}_corrupted_{}-{:02}-{:02}_{:02}-{:02}-{:02}.dat",
            now.year(),
            now.month() as u8,
            now.day(),
            now.hour(),
            now.minute(),
            now.second()
        ));
        if let Err(e) = fs::rename(self.get_player_data_path(uuid), &backup_path) {
            error!("Failed to back up corrupted player data for {uuid}: {e}");
        }
    }

    /// Saves a player's data file, keeping the previous file as `<uuid>.dat_old`.
    ///
    /// The data is written to a temporary file first, so a failed or interrupted save cannot destroy
    /// the previous data: it stays in `<uuid>.dat`, or in `<uuid>.dat_old` if the save stopped right
    /// after moving it there.
    pub fn save_player_data(&self, uuid: &Uuid, data: NbtCompound) -> Result<(), PlayerDataError> {
        // Skip saving if disabled in config
        if !self.is_save_enabled() {
            return Ok(());
        }

        let path = self.get_player_data_path(uuid);

        // Ensure parent directory exists
        if let Some(parent) = path.parent()
            && let Err(e) = create_dir_all(parent)
        {
            error!("Failed to create player data directory for {uuid}: {e}");
            return Err(PlayerDataError::Io(e));
        }

        match self.write_player_data_file(uuid, data) {
            Ok(()) => {
                debug!("Saved player data for {uuid} to disk");
                Ok(())
            }
            Err(e) => {
                error!("Failed to save player data for {uuid}: {e}");
                Err(e)
            }
        }
    }

    fn write_player_data_file(
        &self,
        uuid: &Uuid,
        data: NbtCompound,
    ) -> Result<(), PlayerDataError> {
        // A fresh name per save, because saves of the same player can run concurrently.
        let temporary = Builder::new()
            .prefix(&format!("{uuid}-"))
            .suffix(".dat")
            .tempfile_in(self.get_data_path())?;

        write_gzip_compound_tag(data, temporary.as_file())
            .map_err(|e| PlayerDataError::Nbt(e.to_string()))?;
        temporary.as_file().sync_all()?;

        let path = self.get_player_data_path(uuid);
        if let Err(e) = fs::rename(&path, self.get_player_data_backup_path(uuid))
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(PlayerDataError::Io(e));
        }
        temporary
            .persist(&path)
            .map_err(|e| PlayerDataError::Io(e.error))?;
        #[cfg(unix)]
        fs::File::open(self.get_data_path())?.sync_all()?;
        Ok(())
    }
}

/// Reads a gzipped player data file. Returns `None` if there is no such file.
fn read_player_data_file(path: &Path) -> Result<Option<NbtCompound>, PlayerDataError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(PlayerDataError::Io(e)),
    };
    // Decode from memory so disk I/O errors stay `PlayerDataError::Io` and only corrupt data
    // becomes `PlayerDataError::Nbt`.
    read_gzip_compound_tag(Cursor::new(bytes))
        .map(Some)
        .map_err(|e| PlayerDataError::Nbt(e.to_string()))
}
