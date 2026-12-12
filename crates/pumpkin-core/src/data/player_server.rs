use crate::{
    entity::{NBTStorage, player::Player},
    server::Server,
};
use crossbeam::atomic::AtomicCell;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use rustc_hash::FxHashMap;
use std::sync::{Arc, OnceLock};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tracing::{debug, error};
use uuid::Uuid;

/// Helper for managing player data in the server context.
///
/// This struct provides server-wide access to the `PlayerDataStorage` and
/// convenience methods for player handling.
pub struct ServerPlayerData {
    storage: Arc<PlayerDataStorage>,
    save_interval: Duration,
    last_save: AtomicCell<Instant>,
    saved_names: OnceLock<FxHashMap<String, Uuid>>,
}

impl ServerPlayerData {
    /// Creates a new `ServerPlayerData` with specified configuration.
    pub fn new(data_path: impl Into<PathBuf>, save_interval: Duration, enabled: bool) -> Self {
        Self {
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled)),
            save_interval,
            last_save: AtomicCell::new(Instant::now()),
            saved_names: OnceLock::new(),
        }
    }

    /// Handles a player leaving the server.
    ///
    /// This function saves player data when they disconnect.
    ///
    /// # Arguments
    ///
    /// * `player` - The player who left.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn handle_player_leave(&self, player: &Arc<Player>) -> Result<(), PlayerDataError> {
        player
            .player_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .on_closed(player.as_ref());
        player.on_handled_screen_closed();

        let now_ms = now_unix_ms();
        player
            .last_played
            .store(now_ms, std::sync::atomic::Ordering::Relaxed);

        self.extract_data_and_save_player(player)
    }

    /// Performs periodic maintenance tasks.
    ///
    /// This function is called synchronously on the server tick loop to check
    /// if it is time to save player data.
    pub fn tick(&self, server: &Server) {
        let now = Instant::now();

        // Only save players periodically based on save_interval
        let last_save = self.last_save.load();
        let should_save = now.duration_since(last_save) >= self.save_interval;

        if should_save && self.storage.is_save_enabled() {
            self.last_save.store(now);
            // Snapshot all online players periodically across all worlds
            let mut snapshots = Vec::new();
            let now_ms = now_unix_ms();
            for world in server.worlds.load().iter() {
                for player in world.players.load().iter() {
                    if !player.client.should_persist_player_data() {
                        continue;
                    }
                    player
                        .last_played
                        .store(now_ms, std::sync::atomic::Ordering::Relaxed);
                    let mut nbt = NbtCompound::new();
                    player.write_nbt(&mut nbt);
                    snapshots.push((player.gameprofile.id, nbt));
                }
            }

            if snapshots.is_empty() {
                return;
            }

            let storage = self.storage.clone();
            // The tick runs on a simulation thread with no Tokio context, so use the
            // server's runtime handle instead of `tokio::task::spawn_blocking`.
            server.runtime.spawn_blocking(move || {
                for (uuid, nbt) in snapshots {
                    if let Err(e) = storage.save_player_data(&uuid, nbt) {
                        error!("Failed to save player data for {uuid}: {e}");
                    }
                }
                debug!("Periodic player data save completed");
            });
        }
    }

    /// Saves all players' data immediately.
    ///
    /// This function immediately saves all online players' data to disk.
    /// Useful for server shutdown or backup operations.
    pub fn save_all_players(&self, server: &Server) -> Result<(), PlayerDataError> {
        let mut total_players = 0;
        let now_ms = now_unix_ms();

        // Save players from all worlds
        for world in server.worlds.load().iter() {
            for player in world
                .players
                .load()
                .iter()
                .filter(|player| player.client.should_persist_player_data())
            {
                player
                    .last_played
                    .store(now_ms, std::sync::atomic::Ordering::Relaxed);
                self.extract_data_and_save_player(player)?;
                total_players += 1;
            }
        }

        debug!("Saved data for {total_players} online players");
        Ok(())
    }

    /// Loads player data and applies it to a player.
    ///
    /// This function loads a player's data and applies it to their Player instance.
    /// For new players, it creates default data without errors.
    ///
    /// # Arguments
    ///
    /// * `player` - The player to load data for and apply to.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn load_data(&self, uuid: &uuid::Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        let result = self.storage.load_player_data(uuid);

        match result {
            Ok((should_load, data)) => {
                if !should_load {
                    // No data to load, continue with default data
                    return Ok(None);
                }
                Ok(Some(data))
            }
            Err(e) => {
                if self.storage.is_save_enabled() {
                    // Only log as error if player data saving is enabled
                    error!("Error loading player data for {uuid}: {e}");
                } else {
                    // Otherwise just log as info since it's expected
                    debug!("Not loading player data for {uuid} (saving disabled)");
                }
                // Continue with default data even if there's an error
                Ok(None)
            }
        }
    }

    /// Index older saves on the first cache miss. New logins already update the user cache.
    pub(crate) fn saved_uuid_by_name(&self, name: &str) -> Option<Uuid> {
        if !self.storage.is_save_enabled() {
            return None;
        }
        let names = self.saved_names.get_or_init(|| {
            let mut names = FxHashMap::default();
            let Ok(files) = std::fs::read_dir(self.storage.get_data_path()) else {
                return FxHashMap::default();
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().is_none_or(|ext| ext != "dat") {
                    continue;
                }
                let Some(id) = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .and_then(|stem| Uuid::parse_str(stem).ok())
                else {
                    continue;
                };
                let Ok(Some(data)) = self.load_data(&id) else {
                    continue;
                };
                if let Some(name) = data.get_string("LastKnownName") {
                    let last_seen = data.get_long("LastPlayed").unwrap_or_default();
                    let entry = names
                        .entry(name.to_ascii_lowercase())
                        .or_insert((last_seen, id));
                    *entry = (*entry).max((last_seen, id));
                }
            }
            names
                .into_iter()
                .map(|(name, (_, id))| (name, id))
                .collect()
        });
        names.get(&name.to_ascii_lowercase()).copied()
    }

    /// Sets `first_played` from the `.dat` file's creation time when the saved data has no
    /// `FirstPlayed`, as files written before it was stored lack it.
    pub fn restore_legacy_first_played(&self, player: &crate::entity::player::Player) {
        if player
            .first_played
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
        {
            return;
        }
        if let Some((created, _)) = self.file_timestamps(&player.gameprofile.id)
            && created > 0
        {
            player.first_played.store(
                i64::try_from(created).unwrap_or(i64::MAX),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }

    /// Returns `(created_ms, modified_ms)` Unix timestamps for a player's `.dat` file if it exists.
    #[must_use]
    pub fn file_timestamps(&self, uuid: &uuid::Uuid) -> Option<(u64, u64)> {
        let meta = std::fs::metadata(self.storage.get_player_data_path(uuid)).ok()?;
        let to_ms = |time: std::io::Result<std::time::SystemTime>| -> u64 {
            time.ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        };
        let modified = to_ms(meta.modified());
        let created = to_ms(meta.created());
        Some((if created > 0 { created } else { modified }, modified))
    }

    /// Extracts and saves data from a player.
    ///
    /// This function extracts NBT data from a player and saves it to disk.
    ///
    /// # Arguments
    ///
    /// * `player` - The player to extract and save data for.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn extract_data_and_save_player(&self, player: &Player) -> Result<(), PlayerDataError> {
        if !self.storage.is_save_enabled() || !player.client.should_persist_player_data() {
            return Ok(());
        }

        let uuid = player.gameprofile.id;
        let mut nbt = NbtCompound::new();
        player.write_nbt(&mut nbt);

        self.storage.save_player_data(&uuid, nbt)?;
        Ok(())
    }
}

pub(crate) fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod test {
    use crate::data::player_server::ServerPlayerData;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::data::player_data::PlayerDataStorage;
    use std::time::Duration;
    use std::time::Instant;
    use tempfile::tempdir;
    use uuid::Uuid;

    #[test]
    fn saved_name_lookup_prefers_the_latest_owner() {
        let dir = tempdir().unwrap();
        let players = ServerPlayerData::new(dir.path(), Duration::from_mins(5), true);
        let old = Uuid::new_v4();
        let current = Uuid::new_v4();
        for (id, last_seen) in [(current, 200), (old, 100)] {
            let mut data = NbtCompound::new();
            data.put_string("LastKnownName", "Alex".into());
            data.put_long("LastPlayed", last_seen);
            players.storage.save_player_data(&id, data).unwrap();
        }
        assert_eq!(players.saved_uuid_by_name("aLeX"), Some(current));
        assert_eq!(players.saved_uuid_by_name("Steve"), None);
    }

    #[tokio::test]
    async fn player_data_storage_new() {
        // Create a temporary directory for testing
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path.clone(), true);

        assert_eq!(storage.get_data_path().as_path(), path.as_path());
        // Note: save_enabled might be configured differently in your actual code
    }

    #[tokio::test]
    async fn player_data_storage_get_player_data_path() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path.clone(), true);

        let uuid = Uuid::new_v4();
        let expected_path = path.join(format!("{uuid}.dat"));

        assert_eq!(storage.get_player_data_path(&uuid), expected_path);
    }

    #[tokio::test]
    async fn player_data_storage_save_and_load() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, true); // Ensure saving is enabled for this test

        let uuid = Uuid::new_v4();

        // Create test data
        let mut nbt = NbtCompound::new();
        nbt.put_string("TestKey", "TestValue".to_string());
        nbt.put_int("TestInt", 42);

        // Save the data
        storage.save_player_data(&uuid, nbt).unwrap();

        // Load the data
        let (load_success, loaded_nbt) = storage.load_player_data(&uuid).unwrap();

        assert!(load_success);
        assert_eq!(loaded_nbt.get_string("TestKey").unwrap(), "TestValue");
        assert_eq!(loaded_nbt.get_int("TestInt").unwrap(), 42);
    }

    #[tokio::test]
    async fn player_data_storage_load_nonexistent() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, true); // Ensure saving is enabled for this test

        let uuid = Uuid::new_v4();

        // Try to load non-existent data
        let (load_success, empty_nbt) = storage.load_player_data(&uuid).unwrap();

        assert!(!load_success);
        assert_eq!(empty_nbt.child_tags.len(), 0);
    }

    #[tokio::test]
    async fn player_data_storage_disabled() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, false);

        let uuid = Uuid::new_v4();
        let mut nbt = NbtCompound::new();
        nbt.put_string("TestKey", "TestValue".to_string());

        // Save should succeed but do nothing
        let save_result = storage.save_player_data(&uuid, nbt);
        assert!(save_result.is_ok());

        // Load should return empty data
        let (load_success, empty_nbt) = storage.load_player_data(&uuid).unwrap();
        assert!(!load_success);
        assert_eq!(empty_nbt.child_tags.len(), 0);
    }

    #[tokio::test]
    async fn server_player_data_new() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();
        let save_interval = Duration::from_mins(5);

        let player_data = ServerPlayerData::new(path, save_interval, true);

        assert_eq!(player_data.save_interval, save_interval);
        assert!(
            Instant::now().duration_since(player_data.last_save.load()) < Duration::from_secs(1)
        );
    }

    #[tokio::test]
    async fn player_data_file_structure() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let uuid = Uuid::new_v4();
        let storage = PlayerDataStorage::new(path, true);

        // Create and save player data
        let mut nbt = NbtCompound::new();
        nbt.put_string("name", "TestPlayer".to_string());
        nbt.put_int("level", 42);
        storage.save_player_data(&uuid, nbt).unwrap();

        // Verify the file exists
        let player_data_path = storage.get_player_data_path(&uuid);
        assert!(player_data_path.exists());

        // Load it again and verify content
        let (success, loaded_data) = storage.load_player_data(&uuid).unwrap();
        assert!(success);
        assert_eq!(loaded_data.get_string("name").unwrap(), "TestPlayer");
        assert_eq!(loaded_data.get_int("level").unwrap(), 42);
    }
}
