use crate::{
    entity::{NBTStorage, player::Player},
    server::Server,
};
use crossbeam::atomic::AtomicCell;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use rustc_hash::FxHashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tracing::{debug, error};

#[derive(Default)]
pub(crate) struct PlayerSaveOrder {
    next: AtomicU64,
    written: Mutex<Option<SaveVersion>>,
    session: Mutex<SessionState>,
}

#[derive(Default)]
enum SessionState {
    #[default]
    Unregistered,
    Active(Arc<SessionReservation>),
    Closed,
}

struct SessionReservation {
    uuid: uuid::Uuid,
    sessions: Arc<Mutex<FxHashSet<uuid::Uuid>>>,
}

impl Drop for SessionReservation {
    fn drop(&mut self) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.uuid);
    }
}

impl PlayerSaveOrder {
    pub(crate) fn close_session(&self) {
        *self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = SessionState::Closed;
    }
}

// Disconnect must sort after every periodic snapshot, even one taken from a stale player list.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SaveVersion {
    Online(u64),
    Disconnect,
}

struct PlayerSnapshot {
    uuid: uuid::Uuid,
    order: Arc<PlayerSaveOrder>,
    version: SaveVersion,
    nbt: NbtCompound,
}

impl PlayerSnapshot {
    fn capture(player: &Player) -> Self {
        let order = player.save_order.clone();
        let version = SaveVersion::Online(order.next.fetch_add(1, Ordering::Relaxed));
        let mut nbt = NbtCompound::new();
        player.write_nbt(&mut nbt);
        Self {
            uuid: player.gameprofile.id,
            order,
            version,
            nbt,
        }
    }

    fn write(self, storage: &PlayerDataStorage) -> Result<(), PlayerDataError> {
        // Hold the lock through the write so an older snapshot can't overwrite a newer one.
        let mut written = self
            .order
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if Some(self.version) > *written {
            // Keep the UUID reserved until the write finishes.
            let _session = match &*self
                .order
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                SessionState::Unregistered => None,
                SessionState::Active(reservation) => Some(reservation.clone()),
                SessionState::Closed => return Ok(()),
            };
            storage.save_player_data(&self.uuid, self.nbt)?;
            *written = Some(self.version);
        }
        Ok(())
    }
}

/// Coordinates player data reads and saves across sessions.
pub struct ServerPlayerData {
    storage: Arc<PlayerDataStorage>,
    sessions: Arc<Mutex<FxHashSet<uuid::Uuid>>>,
    save_interval: Duration,
    last_save: AtomicCell<Instant>,
    periodic: Arc<tokio::sync::Semaphore>,
}

impl ServerPlayerData {
    /// Configures player storage and the interval between automatic saves.
    pub fn new(data_path: impl Into<PathBuf>, save_interval: Duration, enabled: bool) -> Self {
        Self {
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled)),
            sessions: Arc::default(),
            save_interval,
            last_save: AtomicCell::new(Instant::now()),
            periodic: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    // A player can leave the world before the final save finishes.
    pub(crate) fn reserve_session(&self, uuid: uuid::Uuid, order: &PlayerSaveOrder) -> bool {
        let mut session = order
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*session {
            SessionState::Active(_) => return true,
            SessionState::Closed => return false,
            SessionState::Unregistered => {}
        }
        if !self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(uuid)
        {
            return false;
        }
        *session = SessionState::Active(Arc::new(SessionReservation {
            uuid,
            sessions: self.sessions.clone(),
        }));
        true
    }

    pub(crate) fn has_session(&self, uuid: uuid::Uuid) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&uuid)
    }

    /// Returns items from the open screen before saving the player's final inventory.
    pub fn handle_player_leave(&self, player: &Arc<Player>) -> Result<(), PlayerDataError> {
        let items = player
            .player_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .on_closed(player.as_ref());
        player.return_screen_items(items);
        player.on_handled_screen_closed();

        if !self.storage.is_save_enabled() || !player.client.can_save_player_data() {
            return Ok(());
        }
        let mut final_save = PlayerSnapshot::capture(player);
        final_save.version = SaveVersion::Disconnect;
        final_save.write(&self.storage)
    }

    pub(crate) fn needs_snapshot(&self, server: &Server) -> bool {
        if !self.save_due() || self.periodic.available_permits() == 0 {
            return false;
        }
        if server.worlds.load().iter().any(|world| {
            world
                .players
                .load()
                .iter()
                .any(|player| player.client.can_save_player_data())
        }) {
            return true;
        }
        // Without a new deadline, an empty server would check every tick.
        self.last_save.store(Instant::now());
        false
    }

    fn save_due(&self) -> bool {
        self.storage.is_save_enabled() && self.last_save.load().elapsed() >= self.save_interval
    }

    /// Takes a snapshot when a save is due and writes it off the tick thread.
    pub fn tick(&self, server: &Server) {
        if let Ok(permit) = self.periodic.clone().try_acquire_owned()
            && self.save_due()
        {
            self.last_save.store(Instant::now());
            let mut snapshots = Vec::new();
            for world in server.worlds.load().iter() {
                for player in world.players.load().iter() {
                    if !player.client.can_save_player_data() {
                        continue;
                    }
                    snapshots.push(PlayerSnapshot::capture(player));
                }
            }

            if snapshots.is_empty() {
                return;
            }

            let storage = self.storage.clone();
            server.tick_tasks.spawn_blocking_on(
                move || {
                    let _permit = permit;
                    for snapshot in snapshots {
                        let uuid = snapshot.uuid;
                        if let Err(e) = snapshot.write(&storage) {
                            error!("Failed to save player data for {uuid}: {e}");
                        }
                    }
                    debug!("Periodic player data save completed");
                },
                &server.runtime,
            );
        }
    }

    /// Saves eligible players in every world and returns the first write error, if any.
    pub fn save_all_players(&self, server: &Server) -> Result<(), PlayerDataError> {
        let mut total_players = 0;
        let mut first_error = None;

        for world in server.worlds.load().iter() {
            for player in world
                .players
                .load()
                .iter()
                .filter(|player| player.client.can_save_player_data())
            {
                match self.extract_data_and_save_player(player) {
                    Ok(()) => total_players += 1,
                    Err(err) => {
                        error!(
                            "Failed to save player data for {}: {err}",
                            player.gameprofile.id
                        );
                        first_error.get_or_insert(err);
                    }
                }
            }
        }

        debug!("Saved data for {total_players} online players");
        first_error.map_or(Ok(()), Err)
    }

    /// Returns the saved NBT for this UUID, or `None` if the data is missing or unreadable.
    pub fn load_data(&self, uuid: &uuid::Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        let result = self.storage.load_player_data(uuid);

        match result {
            Ok((should_load, data)) => {
                if !should_load {
                    return Ok(None);
                }
                Ok(Some(data))
            }
            Err(e) => {
                if self.storage.is_save_enabled() {
                    error!("Error loading player data for {uuid}: {e}");
                } else {
                    debug!("Not loading player data for {uuid} (saving disabled)");
                }
                Ok(None)
            }
        }
    }

    /// Saves a snapshot unless saving is disabled or a newer snapshot was already written.
    pub fn extract_data_and_save_player(&self, player: &Player) -> Result<(), PlayerDataError> {
        if !self.storage.is_save_enabled() || !player.client.can_save_player_data() {
            return Ok(());
        }

        PlayerSnapshot::capture(player).write(&self.storage)
    }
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
    fn a_failed_disconnect_cannot_leave_old_writes_for_the_next_session()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{PlayerSaveOrder, PlayerSnapshot, SaveVersion};
        use std::sync::Arc;

        let folder = tempdir()?;
        let data = ServerPlayerData::new(folder.path(), Duration::ZERO, true);
        let uuid = Uuid::new_v4();
        let snapshot = |order: &Arc<PlayerSaveOrder>, version, level| {
            let mut nbt = NbtCompound::new();
            nbt.put_int("XpLevel", level);
            PlayerSnapshot {
                uuid,
                order: order.clone(),
                version,
                nbt,
            }
        };
        let first = Arc::new(PlayerSaveOrder::default());
        let next = Arc::new(PlayerSaveOrder::default());
        assert!(data.reserve_session(uuid, &first));
        assert!(data.reserve_session(Uuid::new_v4(), &PlayerSaveOrder::default()));
        let late = snapshot(&first, SaveVersion::Online(1), 3);
        let path = data.storage.get_player_data_path(&uuid);
        std::fs::create_dir(&path)?;
        assert!(
            snapshot(&first, SaveVersion::Disconnect, 4)
                .write(&data.storage)
                .is_err()
        );
        std::fs::remove_dir(path)?;
        first.close_session();
        assert!(data.reserve_session(uuid, &next));
        snapshot(&next, SaveVersion::Online(0), 7).write(&data.storage)?;
        late.write(&data.storage)?;
        assert_eq!(
            data.load_data(&uuid)?
                .ok_or("missing save")?
                .get_int("XpLevel"),
            Some(7)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_busy_writer_skips_periodic_capture_until_the_next_due_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;
        use std::sync::atomic::Ordering::Relaxed;
        let folder = tempdir()?;
        let server = test_support::server_with(&folder, |config| {
            config.player_data.save_player_cron_interval = 0;
        })
        .await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SlowSave")?;
        let data = &server.player_data_storage;
        let before = player.save_order.next.load(Relaxed);
        let queued = {
            let _writing = player.save_order.written.lock().unwrap();
            assert!(data.needs_snapshot(&server));
            data.tick(&server);
            assert!(!data.needs_snapshot(&server));
            data.tick(&server);
            player.save_order.next.load(Relaxed)
        };
        assert_eq!(queued, before + 1);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !server.tick_tasks.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        player.set_experience_level(42, false);
        assert!(data.needs_snapshot(&server));
        data.tick(&server);
        server.stop_ticking().await;
        assert_eq!(player.save_order.next.load(Relaxed), before + 2);
        let saved = data
            .load_data(&player.gameprofile.id)?
            .ok_or("Missing saved data")?;
        assert_eq!(saved.get_int("XpLevel"), Some(42));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_late_periodic_save_cannot_overwrite_a_disconnect()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use futures::FutureExt;
        use pumpkin_data::dimension::Dimension;

        let folder = tempdir()?;
        let server = test_support::server_with(&folder, |config| {
            config.player_data.save_player_cron_interval = 0;
        })
        .await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Saved")?;
        let data = &server.player_data_storage;
        let late = super::PlayerSnapshot::capture(&player);
        player.set_experience_level(7, false);
        let writing = player.save_order.written.lock().unwrap();
        data.tick(&server);
        assert!(server.stop_ticking().now_or_never().is_none());
        drop(writing);
        server.stop_ticking().await;
        player.set_experience_level(8, false);
        player.remove().await;
        player.save_on_disconnect(&server).await;
        late.write(&data.storage)?;
        player.set_experience_level(11, false);
        super::PlayerSnapshot::capture(&player).write(&data.storage)?;
        let saved = data
            .load_data(&player.gameprofile.id)?
            .ok_or("Missing player data")?;
        assert_eq!(saved.get_int("XpLevel"), Some(8));
        server.remove_player(&player);
        server.shutdown().await;
        Ok(())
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
