use crate::{
    entity::{NBTStorage, player::Player},
    server::Server,
};
use crossbeam::atomic::AtomicCell;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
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
    stale_vehicle: Arc<dashmap::DashMap<uuid::Uuid, PathBuf>>,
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

// A file sync does not persist directory entries on Unix. Sync both creation
// and deletion so a restart sees the same ownership decision as the server.
#[cfg(unix)]
fn sync_marker_directory(marker: &std::path::Path) -> std::io::Result<()> {
    if let Some(directory) = marker.parent() {
        std::fs::File::open(directory)?.sync_all()?;
    }
    Ok(())
}

fn has_vehicle_cargo(entity: &NbtCompound) -> bool {
    entity.get_list("Items").is_some()
        || entity.get_string("LootTable").is_some()
        || entity
            .get_list("Passengers")
            .unwrap_or_default()
            .iter()
            .filter_map(NbtTag::extract_compound)
            .any(has_vehicle_cargo)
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
                self.suppress_vehicle(player.gameprofile.id);
                Err(error)
            }
        }
    }

    fn vehicle_marker(&self, id: &uuid::Uuid) -> PathBuf {
        self.storage
            .get_player_data_path(id)
            .with_extension("stale-vehicle")
    }

    /// Keep a failed handoff invalid across restarts, including when a delayed
    /// autosave replaces the player file after disconnect. If the directory is
    /// unwritable too, retain the in-process guard and report the durability gap.
    fn suppress_vehicle(&self, id: uuid::Uuid) {
        let marker = self.vehicle_marker(&id);
        self.stale_vehicle.insert(id, marker.clone());
        let result = std::fs::File::create(&marker).and_then(|file| file.sync_all());
        #[cfg(unix)]
        let result = result.and_then(|()| sync_marker_directory(&marker));
        if let Err(error) = result {
            error!("Could not persist vehicle recovery for {id} across restarts: {error}");
        }
    }

    fn finish_vehicle_save(&self, player: &Player) -> Result<(), PlayerDataError> {
        if !player.finish_vehicle_disconnect() {
            // Another rider or inventory transaction won during the write.
            // Leave the entire live tree in world storage and retire our copy
            // before allowing another login for this UUID.
            self.suppress_vehicle(player.gameprofile.id);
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
        let mut first_error = None;

        // Save players from all worlds
        for world in server.worlds.load().iter() {
            for player in world
                .players
                .load()
                .iter()
                .filter(|player| player.client.should_persist_player_data())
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
            Ok((should_load, mut data)) => {
                // A failed first save can leave a marker without a player file.
                // Remember it too, so the first successful save can clear it.
                let marker = self.vehicle_marker(uuid);
                if self.storage.is_save_enabled()
                    && (self.stale_vehicle.contains_key(uuid)
                        || marker.try_exists().inspect_err(|error| {
                            error!("Cannot verify vehicle ownership for {uuid}: {error}");
                        })?)
                {
                    self.stale_vehicle.insert(*uuid, marker);
                    data.child_tags.remove("RootVehicle");
                }
                Ok(should_load.then_some(data))
            }
            Err(error) => {
                error!("Error loading player data for {uuid}: {error}");
                Err(error)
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
        mut nbt: NbtCompound,
        stale: &dashmap::DashMap<uuid::Uuid, PathBuf>,
        leaving: bool,
    ) -> Result<bool, PlayerDataError> {
        // A live cargo inventory can change after an autosave. Keep the
        // attachment UUID, but leave the only cargo copy in world storage
        // until disconnect can validate and retire the complete tree.
        if !leaving
            && let Some(NbtTag::Compound(root)) = nbt.child_tags.get_mut("RootVehicle")
            && root.get_compound("Entity").is_some_and(has_vehicle_cargo)
        {
            root.child_tags.remove("Entity");
        }
        let tree = nbt
            .get_compound("RootVehicle")
            .and_then(|root| root.get_compound("Entity"))
            .cloned()
            .map(Arc::new);
        let mut committed = false;
        let mut cleanup = Ok(());
        save.write_and_commit(nbt, || {
            committed = true;
            // Keep cleanup and publication ordered with writes for this UUID.
            // A failed cleanup leaves ownership with the live world.
            player.record_saved_tree(None);
            let removed = stale.remove_if(&player.gameprofile.id, |_, marker| {
                if !leaving && player.is_disconnecting() {
                    return false;
                }
                if let Err(error) = std::fs::remove_file(marker)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    cleanup = Err(error);
                    return false;
                }
                true
            });
            #[cfg(unix)]
            if let Some((_, marker)) = removed {
                cleanup = sync_marker_directory(&marker);
            }
            #[cfg(not(unix))]
            drop(removed);
            if cleanup.is_ok() && !stale.contains_key(&player.gameprofile.id) {
                player.record_saved_tree(tree);
            }
        })?;
        cleanup.map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("player saved but vehicle recovery marker cleanup failed: {error}"),
            )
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

    struct BoardingPassenger {
        entity: Entity,
        boat: std::sync::Weak<BoatEntity>,
        rider: Arc<Player>,
    }

    impl EntityBase for BoardingPassenger {
        fn get_entity(&self) -> &Entity {
            &self.entity
        }

        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }

        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }

        fn write_custom_nbt(&self, _nbt: &mut NbtCompound) {
            if let Some(boat) = self.boat.upgrade() {
                if self.rider.get_entity().has_vehicle() {
                    assert!(boat.get_entity().remove_passenger(self.rider.entity_id()));
                }
                assert!(
                    boat.get_entity()
                        .add_passenger_forced(boat.clone(), self.rider.clone())
                );
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn autosave_remount_keeps_only_the_live_attachment() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let passenger = Arc::new(BoardingPassenger {
            entity: Entity::new(world.clone(), CENTER, &EntityType::PIG),
            boat: Arc::downgrade(&boat),
            rider: owner.clone(),
        });
        assert!(world.spawn_entity(passenger.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), passenger)
        );
        let revision = owner.get_entity().riding_revision();
        disk.extract_data_and_save_player(&owner)?;
        assert_ne!(owner.get_entity().riding_revision(), revision);
        assert!(boat.get_entity().has_passenger(owner.entity_id()));
        let saved = disk
            .load_data(&owner.gameprofile.id)?
            .ok_or("missing player")?;
        let root = saved
            .get_compound("RootVehicle")
            .ok_or("missing attachment")?;
        assert_eq!(root.get_uuid("Attach"), Some(boat.get_entity().entity_uuid));
        assert!(root.get_compound("Entity").is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn autosave_rechecks_sole_rider_after_serializing_passengers() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let (other, _watcher) = bedrock_rider(&server, &world, "Other").await?;
        let boat = mount_boat(&owner);
        let passenger = Arc::new(BoardingPassenger {
            entity: Entity::new(world.clone(), CENTER, &EntityType::PIG),
            boat: Arc::downgrade(&boat),
            rider: other.clone(),
        });
        assert!(world.spawn_entity(passenger.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), passenger)
        );
        assert!(!other.get_entity().has_vehicle());
        disk.extract_data_and_save_player(&owner)?;
        assert!(boat.get_entity().has_passenger(other.entity_id()));
        disk.extract_data_and_save_player(&other)?;
        for rider in [owner, other] {
            let saved = disk
                .load_data(&rider.gameprofile.id)?
                .ok_or("missing player")?;
            assert!(saved.get_compound("RootVehicle").is_none());
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn corrupt_player_record_preserves_evidence_and_recovers_without_a_stale_mount() -> TestResult {
        let folder = tempdir()?;
        let disk = ServerPlayerData::new(folder.path(), Duration::ZERO, true);
        let id = Uuid::new_v4();
        let path = disk.storage.get_player_data_path(&id);
        let corrupt = b"incomplete player data";
        std::fs::write(&path, corrupt)?;
        assert!(disk.load_data(&id)?.is_none());
        let mut old = NbtCompound::new();
        old.put_int("Score", 7);
        let mut root = NbtCompound::new();
        root.put_uuid("Attach", Uuid::new_v4());
        old.put_compound("RootVehicle", root);
        std::fs::write(
            path.with_extension("dat_old"),
            pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(old.clone())?,
        )?;
        assert_eq!(disk.load_data(&id)?, Some(old.clone()));
        let mut archives = std::fs::read_dir(folder.path())?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains("_corrupted_"));
        let archive = archives.next().ok_or("missing archive")?.path();
        assert_eq!(std::fs::read(&archive)?, corrupt);
        assert!(archives.next().is_none());

        std::fs::write(&archive, &corrupt[..4])?;
        assert_eq!(disk.load_data(&id)?, Some(old.clone()));
        assert_eq!(std::fs::read(&archive)?, corrupt);

        std::fs::write(&archive, b"unrelated data")?;
        assert!(matches!(disk.load_data(&id), Err(PlayerDataError::Io(_))));
        assert_eq!(std::fs::read(&archive)?, b"unrelated data");

        std::fs::remove_file(path)?;
        assert_eq!(disk.load_data(&id)?, Some(old.clone()));
        std::fs::write(disk.vehicle_marker(&id), [])?;
        old.child_tags.remove("RootVehicle");
        assert_eq!(disk.load_data(&id)?, Some(old));
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unreadable_recovery_marker_blocks_real_and_simulated_login() -> TestResult {
        use crate::net::{ClientPlatform, GameProfile};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let name = "TestRider";
        let id = Uuid::new_v3(
            &Uuid::NAMESPACE_OID,
            format!("pumpkin:simulated_player:{}", name.to_ascii_lowercase()).as_bytes(),
        );
        let marker = server.player_data_storage.vehicle_marker(&id);
        std::os::unix::fs::symlink(&marker, &marker)?;
        let profile = GameProfile {
            id,
            name: name.into(),
            properties: arc_swap::ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        let client = Arc::new(ClientPlatform::simulated_player(true));
        assert!(server.add_player(client, profile, None).is_none());
        let login = server
            .spawn_simulated_player_with_persistence(
                &world,
                name,
                CENTER,
                pumpkin_util::GameMode::Survival,
                true,
            )
            .await;
        assert!(login.is_err());
        assert!(server.get_player_by_uuid(id).is_none());
        std::fs::remove_file(marker)?;
        world.level.shutdown().await;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unreadable_mounted_player_file_prevents_default_login() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let id = owner.gameprofile.id;
        let _boat = mount_boat(&owner);

        disk.extract_data_and_save_player(&owner)?;
        let saved = disk.load_data(&id)?.ok_or("missing mounted save")?;
        assert!(saved.get_compound("RootVehicle").is_some());
        let path = disk.storage.get_player_data_path(&id);
        let backup = path.with_extension("backup");
        std::fs::rename(&path, &backup)?;
        std::os::unix::fs::symlink(&path, &path)?;
        assert!(disk.load_data(&id).is_err());
        std::fs::remove_file(&path)?;
        std::fs::rename(backup, &path)?;
        assert_eq!(disk.load_data(&id)?, Some(saved));
        world.level.shutdown().await;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unreadable_vehicle_marker_preserves_the_saved_attachment() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let id = owner.gameprofile.id;
        let _boat = mount_boat(&owner);

        disk.extract_data_and_save_player(&owner)?;
        let saved = disk.load_data(&id)?.ok_or("missing mounted save")?;
        assert!(saved.get_compound("RootVehicle").is_some());
        let marker = disk.vehicle_marker(&id);
        std::os::unix::fs::symlink(&marker, &marker)?;
        assert!(disk.load_data(&id).is_err());
        std::fs::remove_file(marker)?;
        assert_eq!(disk.load_data(&id)?, Some(saved));
        world.level.shutdown().await;
        Ok(())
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
        assert_eq!(disk.load_data(&id)?, Some(latest.clone()));
        let reopened = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        assert_eq!(reopened.load_data(&id)?, Some(latest));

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

        let reopened = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        assert_eq!(reopened.load_data(&id)?, Some(corrected_player.clone()));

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
        assert_eq!(disk.load_data(&id)?, Some(replacement_player.clone()));
        let reopened = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        assert_eq!(reopened.load_data(&id)?, Some(replacement_player));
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
