use crate::{
    entity::{NBTStorage, player::Player},
    server::Server,
};
use crossbeam::atomic::AtomicCell;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use std::sync::Arc;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tracing::{debug, error};

/// Helper for managing player data in the server context.
///
/// This struct provides server-wide access to the `PlayerDataStorage` and
/// convenience methods for player handling.
pub struct ServerPlayerData {
    departing: dashmap::DashSet<uuid::Uuid>,
    admitting: dashmap::DashSet<uuid::Uuid>,
    stale_vehicle: Arc<dashmap::DashSet<uuid::Uuid>>,
    storage: Arc<PlayerDataStorage>,
    save_interval: Duration,
    last_save: AtomicCell<Instant>,
}

/// Keep duplicate-login protection in place between world removal and the
/// final atomic replacement, without holding a map guard over an await.
pub(crate) struct SessionClaim<'a>(&'a dashmap::DashSet<uuid::Uuid>, uuid::Uuid);

impl Drop for SessionClaim<'_> {
    fn drop(&mut self) {
        self.0.remove(&self.1);
    }
}

impl ServerPlayerData {
    pub(crate) fn begin_departure(&self, id: uuid::Uuid) -> Option<SessionClaim<'_>> {
        self.departing
            .insert(id)
            .then(|| SessionClaim(&self.departing, id))
    }

    pub(crate) fn begin_login(&self, id: uuid::Uuid) -> Option<SessionClaim<'_>> {
        self.admitting
            .insert(id)
            .then(|| SessionClaim(&self.admitting, id))
    }

    pub(crate) fn is_departing(&self, id: uuid::Uuid) -> bool {
        self.departing.contains(&id)
    }

    /// Creates a new `ServerPlayerData` with specified configuration.
    pub fn new(data_path: impl Into<PathBuf>, save_interval: Duration, enabled: bool) -> Self {
        Self {
            departing: dashmap::DashSet::new(),
            admitting: dashmap::DashSet::new(),
            stale_vehicle: Arc::default(),
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled)),
            save_interval,
            last_save: AtomicCell::new(Instant::now()),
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

        match self.save_player_snapshot(player, true) {
            Ok(true) => self.finish_vehicle_save(player),
            Ok(false) => Ok(()),
            Err(error) => {
                // The world retains the live vehicle. An earlier player save
                // can still contain a copy, even if the player dismounted.
                self.stale_vehicle.insert(player.gameprofile.id);
                Err(error)
            }
        }
    }

    fn finish_vehicle_save(&self, player: &Player) -> Result<(), PlayerDataError> {
        if !player.finish_vehicle_disconnect() {
            // Another rider or inventory transaction won during the write.
            // Leave the entire live tree in world storage and retire our copy
            // before allowing another login for this UUID.
            self.stale_vehicle.insert(player.gameprofile.id);
            self.save_player_snapshot(player, true)?;
        }
        Ok(())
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
            for world in server.worlds.load().iter() {
                for player in world.players.load().iter() {
                    if !player.client.should_persist_player_data() {
                        continue;
                    }
                    let Some(save) = self.storage.begin_save(player.gameprofile.id) else {
                        continue;
                    };
                    // A player list snapshot can outlive a session. Check after
                    // reserving the write so a later disconnect always wins.
                    if player.is_disconnecting() {
                        continue;
                    }
                    let mut nbt = NbtCompound::new();
                    player.write_nbt(&mut nbt);
                    snapshots.push((player.clone(), save, nbt));
                }
            }

            if snapshots.is_empty() {
                return;
            }

            // The tick runs on a simulation thread with no Tokio context, so use the
            // server's runtime handle instead of `tokio::task::spawn_blocking`.
            let stale = self.stale_vehicle.clone();
            server.runtime.spawn_blocking(move || {
                for (player, save, nbt) in snapshots {
                    let uuid = player.gameprofile.id;
                    if let Err(e) = Self::write_snapshot(&player, save, nbt, &stale, false) {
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

        // Save players from all worlds
        for world in server.worlds.load().iter() {
            for player in world
                .players
                .load()
                .iter()
                .filter(|player| player.client.should_persist_player_data())
            {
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
                let mut data = data;
                if self.stale_vehicle.contains(uuid) {
                    data.child_tags.remove("RootVehicle");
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
        self.save_player_snapshot(player, false).map(|_| ())
    }

    fn save_player_snapshot(
        &self,
        player: &Player,
        leaving: bool,
    ) -> Result<bool, PlayerDataError> {
        if !self.storage.is_save_enabled() || !player.client.should_persist_player_data() {
            return Ok(false);
        }

        let Some(save) = self.storage.begin_save(player.gameprofile.id) else {
            return Ok(false);
        };
        if !leaving && player.is_disconnecting() {
            return Ok(false);
        }
        let mut nbt = NbtCompound::new();
        player.write_nbt(&mut nbt);

        Self::write_snapshot(player, save, nbt, &self.stale_vehicle, leaving)
    }

    fn write_snapshot(
        player: &Player,
        save: pumpkin_world::data::player_data::PlayerSave,
        nbt: NbtCompound,
        stale: &dashmap::DashSet<uuid::Uuid>,
        leaving: bool,
    ) -> Result<bool, PlayerDataError> {
        let tree = nbt
            .get_compound("RootVehicle")
            .and_then(|root| root.get_compound("Entity"))
            .cloned()
            .map(Arc::new);
        let mut committed = false;
        save.write_and_commit(nbt, || {
            // A failed disconnect does not advance the disk generation. An
            // older in-flight autosave can still commit, but cannot restore
            // ownership after the departing session left the tree in-world.
            stale.remove_if(&player.gameprofile.id, |_| {
                leaving || !player.is_disconnecting()
            });
            player.record_saved_tree(tree);
            committed = true;
        })?;
        Ok(committed)
    }
}

#[cfg(test)]
mod test {
    use crate::{
        data::player_server::ServerPlayerData,
        entity::{Entity, EntityBase, NBTStorage, player::Player, vehicle::boat::BoatEntity},
        world::vehicle_tests::{
            CENTER, TestResult, activate_origin_chunk, bedrock_rider, java_rider, vehicle_world,
        },
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
    use std::sync::Arc;
    use std::time::Duration;
    use std::time::Instant;
    use tempfile::tempdir;
    use uuid::Uuid;

    fn mount_boat(owner: &Arc<Player>) -> Arc<BoatEntity> {
        let world = owner.world();
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let hull = boat.get_entity();
        assert!(hull.add_passenger_forced(boat.clone(), owner.clone()));
        boat
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_vehicle_disconnect_keeps_delayed_autosave_out_of_login() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let id = owner.gameprofile.id;
        let boat = mount_boat(&owner);
        let hull = boat.get_entity();
        disk.extract_data_and_save_player(&owner)?;
        let saved = disk.load_data(&id)?.ok_or("missing mounted save")?;
        assert!(saved.get_compound("RootVehicle").is_some());
        let delayed = disk.storage.begin_save(id).ok_or("missing autosave")?;
        let mut autosave = NbtCompound::new();
        NBTStorage::write_nbt(owner.as_ref(), &mut autosave);

        owner.remove().await;
        let temp = disk.storage.get_player_data_path(&id).with_extension("tmp");
        std::fs::create_dir(&temp)?;
        assert!(matches!(
            disk.handle_player_leave(&owner),
            Err(PlayerDataError::Io(_))
        ));
        std::fs::remove_dir(temp)?;
        assert!(!hull.is_removed());
        let mut filtered_player = saved;
        filtered_player.child_tags.remove("RootVehicle");
        assert_eq!(disk.load_data(&id)?, Some(filtered_player));

        assert!(ServerPlayerData::write_snapshot(
            &owner,
            delayed,
            autosave,
            &disk.stale_vehicle,
            false,
        )?);
        let (_, mut latest) = disk.storage.load_player_data(&id)?;
        assert!(latest.child_tags.remove("RootVehicle").is_some());
        assert_eq!(disk.load_data(&id)?, Some(latest));

        // A successful retry really retires the world copy.
        disk.handle_player_leave(&owner)?;
        assert!(hull.is_removed());
        let login = disk.load_data(&id)?.ok_or("missing disconnect save")?;
        assert_eq!(
            login
                .get_compound("RootVehicle")
                .and_then(|root| root.get_uuid("Attach")),
            Some(hull.entity_uuid)
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_vehicle_correction_suppresses_the_tree_until_a_new_commit() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let (other, _watcher) = bedrock_rider(&server, &world, "Other").await?;
        let id = owner.gameprofile.id;
        let boat = mount_boat(&owner);
        let hull = boat.get_entity();
        let delayed = disk.storage.begin_save(id).ok_or("missing autosave")?;
        let mut autosave = NbtCompound::new();
        NBTStorage::write_nbt(owner.as_ref(), &mut autosave);
        owner.remove().await;
        assert!(disk.save_player_snapshot(&owner, true)?);
        let saved = disk.load_data(&id)?.ok_or("missing disconnect save")?;
        assert!(
            saved
                .get_compound("RootVehicle")
                .and_then(|root| root.get_compound("Entity"))
                .is_some()
        );

        // The boat now belongs to the world. Block only the corrective
        // replacement so the old player file remains readable.
        assert!(hull.add_passenger_forced(boat.clone(), other.clone()));
        let temp = disk.storage.get_player_data_path(&id).with_extension("tmp");
        std::fs::create_dir(&temp)?;
        assert!(matches!(
            disk.finish_vehicle_save(&owner),
            Err(PlayerDataError::Io(_))
        ));
        std::fs::remove_dir(temp)?;
        assert!(hull.has_passenger(other.entity_id()));
        let mut corrected_player = saved.clone();
        corrected_player.child_tags.remove("RootVehicle");
        assert_eq!(disk.load_data(&id)?, Some(corrected_player.clone()));

        // A superseded autosave returns success without committing. It must
        // neither replace the file nor make its stale attachment eligible.
        assert!(!ServerPlayerData::write_snapshot(
            &owner,
            delayed,
            autosave,
            &disk.stale_vehicle,
            false,
        )?);
        assert_eq!(disk.storage.load_player_data(&id)?.1, saved);
        assert_eq!(disk.load_data(&id)?, Some(corrected_player.clone()));

        let next = disk.storage.begin_save(id).ok_or("missing new save")?;
        let mut new_attachment = NbtCompound::new();
        new_attachment.put_uuid("Attach", Uuid::new_v4());
        let mut replacement_player = corrected_player;
        replacement_player.put_compound("RootVehicle", new_attachment);
        assert!(ServerPlayerData::write_snapshot(
            &owner,
            next,
            replacement_player.clone(),
            &disk.stale_vehicle,
            true,
        )?);
        assert_eq!(disk.load_data(&id)?, Some(replacement_player));
        world.level.shutdown().await;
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
