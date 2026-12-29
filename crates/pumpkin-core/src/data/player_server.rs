use crate::{
    entity::{NBTStorage, player::Player},
    server::Server,
};
use crossbeam::atomic::AtomicCell;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use std::sync::Arc;
use std::sync::Mutex;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tracing::{debug, error};
use uuid::Uuid;

// Keep visibility and ownership changes synchronous with their caller, even on cancellation.
fn vehicle_file_io<T>(operation: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(operation),
        _ => operation(),
    }
}

struct VehicleCheckpoint {
    previous: Option<Arc<NbtCompound>>,
    cargo: Vec<(crate::entity::PassengerTree, NbtCompound)>,
    inventories: Option<NbtCompound>,
}

impl VehicleCheckpoint {
    // A transfer can restore the same player stack while changing cargo.
    // Keep both sets of guards until the staged player file becomes visible.
    fn publish(
        &self,
        player: &Player,
        commit: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let Some(saved) = &self.inventories else {
            return commit();
        };
        crate::entity::PassengerTree::with_checkpoint(&self.cargo, || {
            player.with_saved_inventories(saved, commit)
        })
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Inventory changed during vehicle checkpoint",
            )
        })?
    }
}

struct TreeTransfer<'a>(&'a std::sync::atomic::AtomicUsize);
impl<'a> TreeTransfer<'a> {
    fn new(player: &'a Player) -> Self {
        player
            .transferring_tree
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self(&player.transferring_tree)
    }
}
impl Drop for TreeTransfer<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

pub(crate) type VehicleSnapshot =
    rustc_hash::FxHashMap<pumpkin_util::math::vector2::Vector2<i32>, rustc_hash::FxHashSet<Uuid>>;
type VehicleLocationSnapshot = (Option<ChunkLocation>, Option<Uuid>);
type ChunkLocation = (PathBuf, pumpkin_util::math::vector2::Vector2<i32>);

#[derive(Default)]
struct VehicleLocation {
    claimed: bool,
    dormant: Option<ChunkLocation>,
    destroyed: bool,
    stored_with_player: bool,
    records: std::collections::HashSet<ChunkLocation>,
}

impl VehicleLocation {
    fn mark_stored_with_player(&mut self) {
        self.claimed = true;
        self.stored_with_player = true;
        self.dormant = None;
    }
}

struct Departure {
    ids: Vec<Uuid>,
    data: NbtCompound,
    settlement: tokio::sync::Mutex<()>,
}

struct VehicleOwner {
    player: Uuid,
    durable: bool,
}

#[derive(Default)]
struct VehicleWrites {
    #[cfg(test)]
    fail_sync: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    before_publish: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    during_publish: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    stale: dashmap::DashMap<Uuid, PathBuf>,
    // Only the final ownership decision is serialized across riders. The
    // individual player writers still stage their snapshots independently.
    // A checkpoint can write more than the player's previous tree. These
    // UUIDs require cleanup on retry but are not owned by the player file.
    pending_members: dashmap::DashMap<Uuid, rustc_hash::FxHashSet<Uuid>>,
    source_writers: dashmap::DashSet<Uuid>,
    checkpointing: Mutex<rustc_hash::FxHashMap<Uuid, std::thread::ThreadId>>,
    checkpoint_done: std::sync::Condvar,
    owners: Mutex<std::collections::HashMap<Uuid, VehicleOwner>>,
}

fn ids_of(tree: Option<&NbtCompound>) -> Vec<Uuid> {
    let mut ids = Vec::new();
    if let Some(tree) = tree {
        vehicle_ids(tree, &mut ids);
    }
    ids
}

struct CheckpointClaim<'a>(&'a VehicleWrites, Uuid);

impl Drop for CheckpointClaim<'_> {
    fn drop(&mut self) {
        self.0
            .checkpointing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.1);
        self.0.checkpoint_done.notify_all();
    }
}

struct VehiclePublication<'a> {
    _dimension: tokio::sync::MutexGuard<'a, ()>,
    _sources: Vec<SessionClaim<'a>>,
}

impl VehicleWrites {
    // A snapshot in another dimension must not republish a source while it is retired.
    fn claim_sources(&self, ids: &[Uuid]) -> std::io::Result<Vec<SessionClaim<'_>>> {
        ids.iter()
            .map(|&id| {
                self.source_writers
                    .insert(id)
                    .then(|| SessionClaim(&self.source_writers, id))
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            "Vehicle source publication in progress",
                        )
                    })
            })
            .collect()
    }

    fn begin_checkpoint(&self, player: Uuid) -> std::io::Result<CheckpointClaim<'_>> {
        let thread = std::thread::current().id();
        let mut active = self
            .checkpointing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // File staging and fsync can outlast the cargo retry budget. Wait
        // for the previous writer without blocking unrelated player saves.
        while let Some(owner) = active.get(&player) {
            let runtime =
                tokio::runtime::Handle::try_current().map(|handle| handle.runtime_flavor());
            if *owner == thread
                || matches!(runtime, Ok(tokio::runtime::RuntimeFlavor::CurrentThread))
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "Vehicle checkpoint in progress",
                ));
            }
            let wait = || {
                self.checkpoint_done
                    .wait(active)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            };
            active = if runtime.is_ok() {
                tokio::task::block_in_place(wait)
            } else {
                wait()
            };
        }
        active.insert(player, thread);
        Ok(CheckpointClaim(self, player))
    }

    fn include_pending(&self, player: Uuid, ids: &mut Vec<Uuid>) {
        let owners = self
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // An incidental member can now be saved with a different rider.
        // Leave its record history to that rider. A reservation or a visible
        // replacement awaiting directory sync cannot settle this obligation.
        self.pending_members.remove_if_mut(&player, |_, pending| {
            pending.retain(|id| {
                !owners
                    .get(id)
                    .is_some_and(|owner| owner.player != player && owner.durable)
            });
            ids.extend(pending.iter().copied());
            ids.sort_unstable();
            ids.dedup();
            pending.is_empty()
        });
    }

    fn obligations(&self, player: Uuid, previous: Option<&NbtCompound>) -> Vec<Uuid> {
        let mut ids = ids_of(previous);
        ids.extend(
            self.owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter_map(|(id, owner)| (owner.player == player).then_some(*id)),
        );
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn release_prior(&self, player: &Player, ids: &[Uuid]) -> bool {
        let others: std::collections::HashSet<_> = {
            let owners = self
                .owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ids.iter()
                .filter_map(|id| owners.get(id).map(|owner| owner.player))
                .filter(|id| *id != player.gameprofile.id)
                .collect()
        };
        if others.is_empty() {
            return true;
        }
        let Some(server) = player.world().server.upgrade() else {
            return false;
        };
        let disk = &server.player_data_storage;
        if !std::ptr::eq(self, disk.vehicles.as_ref()) {
            return false;
        }
        for id in others {
            let Some(prior) = server.get_player_by_uuid(id) else {
                return false;
            };
            if prior.is_disconnecting()
                || disk.is_departing(id)
                || !prior.client.can_save_player_data()
            {
                return false;
            }
            let Some(save) = disk.storage.begin_save(id) else {
                return false;
            };
            let mut data = NbtCompound::new();
            prior.write_nbt(&mut data);
            if ids_of(
                data.get_compound("RootVehicle")
                    .and_then(|root| root.get_compound("Entity")),
            )
            .iter()
            .any(|id| ids.contains(id))
            {
                return false;
            }
            // Do not recursively claim a different vehicle during a swap.
            if let Some(NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle") {
                root.child_tags.remove("Entity");
            }
            if prior.is_disconnecting()
                || !matches!(
                    ServerPlayerData::write_snapshot(&prior, save, data, self, false),
                    Ok(true)
                )
            {
                return false;
            }
        }
        true
    }

    fn clear_marker(&self, player: &Player, leaving: bool) -> std::io::Result<()> {
        let mut cleanup = Ok(());
        // Keep cleanup and publication ordered with writes for this UUID.
        // A failed cleanup leaves ownership with the live world.

        self.stale.remove_if(&player.gameprofile.id, |_, marker| {
            if !leaving && player.is_disconnecting() {
                return false;
            }
            if let Err(error) = std::fs::remove_file(marker)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                cleanup = Err(error);
                return false;
            }
            #[cfg(unix)]
            if let Err(error) = sync_marker_directory(marker) {
                cleanup = Err(error);
                return false;
            }
            true
        });
        cleanup
    }

    fn publish_vehicle(
        &self,
        player: &Player,
        ids: &[Uuid],
        publish: &mut dyn FnMut() -> std::io::Result<std::io::Result<()>>,
    ) -> std::io::Result<()> {
        self.publish(player.gameprofile.id, ids, &mut || {
            #[cfg(test)]
            if let Some(hook) = self.during_publish.lock().unwrap().take() {
                hook();
            }
            let synced = publish()?;
            #[cfg(test)]
            let synced = if self
                .fail_sync
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                Err(std::io::Error::other("Injected directory sync failure"))
            } else {
                synced
            };
            Ok(synced)
        })
    }

    fn publish(
        &self,
        player: Uuid,
        ids: &[Uuid],
        publish: &mut dyn FnMut() -> std::io::Result<std::io::Result<()>>,
    ) -> std::io::Result<()> {
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ids
            .iter()
            .any(|id| owners.get(id).is_some_and(|owner| owner.player != player))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Vehicle claimed by another rider",
            ));
        }
        let synced = publish()?;
        // A visible replacement must block future claimants even when
        // directory sync failed. Preserve old obligations until a durable retry.
        if synced.is_ok() {
            owners.retain(|_, owner| owner.player != player);
        }
        for id in ids {
            owners.insert(
                *id,
                VehicleOwner {
                    player,
                    durable: synced.is_ok(),
                },
            );
        }
        synced
    }
}

struct PendingHandback {
    root: NbtCompound,
    checkpoint: Option<ChunkLocation>,
}

/// Helper for managing player data in the server context.
///
/// This struct provides server-wide access to the `PlayerDataStorage` and
/// convenience methods for player handling.
pub struct ServerPlayerData {
    departing: dashmap::DashSet<uuid::Uuid>,
    admitting: dashmap::DashSet<uuid::Uuid>,
    vehicles: Arc<VehicleWrites>,
    unsettled: dashmap::DashMap<Uuid, Arc<Departure>>,
    owned: dashmap::DashMap<Uuid, VehicleLocation>,
    handbacks: dashmap::DashMap<Uuid, PendingHandback>,
    duplicates: Mutex<std::collections::HashMap<Uuid, std::collections::HashSet<Uuid>>>,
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

pub(crate) fn vehicle_ids(tree: &NbtCompound, ids: &mut Vec<uuid::Uuid>) {
    if let Some(id) = tree.get_uuid("UUID") {
        ids.push(id);
    }
    for child in tree
        .get_list("Passengers")
        .unwrap_or_default()
        .iter()
        .filter_map(NbtTag::extract_compound)
    {
        vehicle_ids(child, ids);
    }
}

// A claimed parent can have passengers that have since dismounted. Preserve
// those subtrees as independent roots at their last saved positions.
pub(crate) fn filter_vehicle_records(records: &mut Vec<NbtCompound>, keep: impl Fn(Uuid) -> bool) {
    fn visit(
        tree: &mut NbtCompound,
        keep: &impl Fn(Uuid) -> bool,
        roots: &mut Vec<NbtCompound>,
        inherited: Option<&NbtTag>,
    ) -> bool {
        let retained = tree.get_uuid("UUID").is_none_or(keep);
        let position = tree.get("Pos").cloned();
        let position = position.as_ref().or(inherited);
        if let Some(NbtTag::List(children)) = tree.child_tags.get_mut("Passengers") {
            children.retain_mut(|child| {
                let NbtTag::Compound(tag) = child else {
                    return true;
                };
                if !visit(tag, keep, roots, position) {
                    return false;
                }
                if !retained {
                    if tag.get("Pos").is_none()
                        && let Some(pos) = position
                    {
                        tag.put("Pos", pos.clone());
                    }
                    roots.push(std::mem::take(tag));
                }
                retained
            });
        }
        retained
    }
    let mut promoted = Vec::new();
    records.retain_mut(|record| visit(record, &keep, &mut promoted, None));
    if !promoted.is_empty() {
        let mut present = Vec::new();
        for record in records.iter() {
            vehicle_ids(record, &mut present);
        }
        for record in promoted {
            if record
                .get_uuid("UUID")
                .is_none_or(|id| !present.contains(&id))
            {
                vehicle_ids(&record, &mut present);
                records.push(record);
            }
        }
    }
}

impl ServerPlayerData {
    pub(crate) fn index_vehicle_owners(&self) -> std::io::Result<()> {
        // Even with player saves disabled, exposing an older world copy would
        // duplicate its cargo when the private save is enabled again.
        // A copied player file must not prevent unrelated players from joining.
        // Resolve whole graphs in stable UUID order, independent of read_dir.
        let mut graphs = std::collections::BTreeMap::new();
        self.storage.visit_primaries(|id, data| {
            if let Some(root) = data.get_compound("RootVehicle")
                && root.get_bool("PumpkinOwned") == Some(true)
                && let Some(tree) = root.get_compound("Entity")
                && !self.vehicle_marker(&id).try_exists()?
            {
                graphs.insert(id, ids_of(Some(tree)));
            }
            Ok(())
        })?;
        let mut owners = self
            .vehicles
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut duplicates = self
            .duplicates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, ids) in graphs {
            let mut disputed = false;
            for uuid in &ids {
                if let Some(other) = owners.get(uuid).map(|owner| owner.player)
                    && other != id
                {
                    error!(
                        "Vehicle {uuid} claimed by both {other} and {id}. Archiving the duplicate on admission"
                    );
                    duplicates.entry(id).or_default().insert(other);
                    disputed = true;
                }
            }
            if !disputed {
                for uuid in ids {
                    owners.insert(
                        uuid,
                        VehicleOwner {
                            player: id,
                            durable: true,
                        },
                    );
                    self.owned
                        .entry(uuid)
                        .or_default()
                        .mark_stored_with_player();
                }
            }
        }
        Ok(())
    }

    // Archive before either side consumes the shared tree. A restart after
    // the winner joins must not turn a second primary into a new owner.
    fn resolve_duplicate_vehicles(&self, id: Uuid) -> Result<(), PlayerDataError> {
        let mut conflicts = self
            .duplicates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let affected: Vec<_> = conflicts
            .iter()
            .filter_map(|(duplicate, owners)| {
                (*duplicate == id || owners.contains(&id)).then_some(*duplicate)
            })
            .collect();
        for duplicate in affected {
            let (loaded, mut data) = self.storage.load_player_data(&duplicate)?;
            if loaded && data.get_compound("RootVehicle").is_some() {
                self.storage.archive_vehicle(duplicate)?;
                data.child_tags.remove("RootVehicle");
                self.storage.save_player_data(&duplicate, data)?;
            }
            conflicts.remove(&duplicate);
        }
        Ok(())
    }

    // A tracked UUID is eligible for activation only after an unload recorded
    // its current location. Live, retired and player-owned copies all reject stale loads.
    pub(crate) fn check_vehicle_owner(&self, player: Uuid, ids: &[Uuid]) -> Result<(), String> {
        let owners = self
            .vehicles
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in ids {
            match owners.get(id) {
                Some(owner) if owner.player != player => {
                    return Err("Saved vehicle belongs to a different player".into());
                }
                None if self.has_vehicle_claim(*id) => {
                    return Err("Vehicle is already managed by world storage".into());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn vehicle_released(&self, id: Uuid) -> bool {
        self.vehicles
            .owners
            .try_lock()
            .is_ok_and(|owners| !owners.contains_key(&id))
    }

    /// The caller holds neither cargo locks nor the dimension save lock.
    /// A skipped or unsynced publication retains its old ownership obligation.
    pub(crate) fn retire_destroyed_cargo(&self, server: &Server, id: Uuid) -> bool {
        let owner = {
            let Ok(owners) = self.vehicles.owners.try_lock() else {
                return false;
            };
            let Some(owner) = owners.get(&id) else {
                return true;
            };
            owner.player
        };
        if server
            .worlds
            .load()
            .iter()
            .any(|world| world.get_entity_by_uuid(id).is_some())
        {
            return false;
        }
        let Some(player) = server.get_player_by_uuid(owner) else {
            return false;
        };
        if let Err(error) = self.save_player_snapshot(&player, false) {
            debug!("Deferring cargo for destroyed vehicle {id}: {error}");
        }
        self.vehicle_released(id)
    }

    pub(crate) fn has_vehicle_claim(&self, id: uuid::Uuid) -> bool {
        self.owned.get(&id).is_some_and(|slot| slot.claimed)
    }

    pub(crate) fn filter_claims(
        &self,
        world: &crate::world::World,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
        records: &mut Vec<NbtCompound>,
    ) {
        filter_vehicle_records(records, |id| {
            let Some(mut slot) = self.owned.get_mut(&id) else {
                return true;
            };
            if !slot.claimed {
                slot.dormant = None;
                return true;
            }
            if slot.dormant.as_ref().is_some_and(|(path, at)| {
                *path == world.level.level_folder.dim_folder && *at == pos
            }) {
                slot.dormant = None;
                return true;
            }
            // Activation found an older copy. Keep its location until the
            // owner's private tree or a synchronized replacement retires it.
            slot.records
                .insert((world.level.level_folder.dim_folder.clone(), pos));
            false
        });
        self.record_chunk(world, pos, records, false);
    }

    pub(crate) fn record_chunk(
        &self,
        world: &crate::world::World,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
        records: &[NbtCompound],
        unloading: bool,
    ) {
        let mut ids = Vec::new();
        for record in records {
            vehicle_ids(record, &mut ids);
        }
        for id in ids {
            let mut slot = self.owned.entry(id).or_default();
            let location = (world.level.level_folder.dim_folder.clone(), pos);
            slot.records.insert(location.clone());
            if unloading {
                slot.dormant = Some(location);
                // Activation will reindex the saved record. Do not retain
                // the travel history of every unloaded mob.
                if !slot.claimed {
                    drop(slot);
                    self.owned
                        .remove_if(&id, |_, slot| !slot.claimed && slot.dormant.is_some());
                }
            }
        }
    }

    /// A source save cannot retire the last checkpoint of a vehicle being
    /// transferred. Only the destination save can confirm the replacement.
    pub(crate) fn pending_transfer(
        &self,
        world: &crate::world::World,
        id: Uuid,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
        preserved: bool,
    ) -> bool {
        self.owned.get(&id).is_some_and(|slot| {
            slot.claimed
                && !slot.destroyed
                && !slot.stored_with_player
                && (preserved
                    || world.get_entity_by_uuid(id).is_none_or(|entity| {
                        let root = entity.get_entity().get_root_vehicle().unwrap_or(entity);
                        root.get_entity().chunk_pos.load() != pos
                    }))
        })
    }

    /// Probe destinations outside this snapshot before taking the source writer.
    /// A healthy move must not leave a second inventory in the old chunk.
    pub(crate) async fn unreadable_transfers(
        &self,
        world: &crate::world::World,
        selected: impl Fn(pumpkin_util::math::vector2::Vector2<i32>) -> bool,
        captured: &rustc_hash::FxHashMap<Uuid, pumpkin_util::math::vector2::Vector2<i32>>,
    ) -> rustc_hash::FxHashSet<Uuid> {
        let mut unreadable = rustc_hash::FxHashSet::default();
        let Some(server) = world.server.upgrade() else {
            return unreadable;
        };
        let path = &world.level.level_folder.dim_folder;
        let mut probes = rustc_hash::FxHashMap::default();
        {
            let worlds = server.worlds.load();
            for slot in &self.owned {
                let id = *slot.key();
                if slot.destroyed
                    || slot.stored_with_player
                    || slot.dormant.is_some()
                    || captured.contains_key(&id)
                    || !slot
                        .records
                        .iter()
                        .any(|(folder, pos)| folder == path && selected(*pos))
                {
                    continue;
                }
                let Some(entity) = worlds.iter().find_map(|other| other.get_entity_by_uuid(id))
                else {
                    continue;
                };
                let root = entity.get_entity().get_root_vehicle().unwrap_or(entity);
                let base = root.get_entity();
                let destination = base.world.load();
                let pos = base.chunk_pos.load();
                let folder = &destination.level.level_folder.dim_folder;
                if (folder == path && selected(pos))
                    || destination.level.get_entity_chunk_sync(&pos).is_some()
                {
                    continue;
                }
                probes
                    .entry((folder.clone(), pos))
                    .or_insert_with(|| (destination.level.clone(), Vec::new()))
                    .1
                    .push(id);
            }
        }
        for ((_, pos), (level, ids)) in probes {
            if level.load_entity_chunk(pos).await.is_none() {
                unreadable.extend(ids);
            }
        }
        unreadable
    }

    pub(crate) fn transfer_sources(
        &self,
        world: &crate::world::World,
        selected: impl Fn(pumpkin_util::math::vector2::Vector2<i32>) -> bool,
        ids: impl Iterator<Item = Uuid>,
    ) -> VehicleSnapshot {
        let mut sources = VehicleSnapshot::default();
        let path = &world.level.level_folder.dim_folder;
        for id in ids {
            let Some(mut slot) = self.owned.get_mut(&id) else {
                continue;
            };
            if slot.destroyed || slot.stored_with_player || slot.records.is_empty() {
                continue;
            }
            slot.claimed = true;
            for (folder, pos) in &slot.records {
                if folder == path && selected(*pos) {
                    sources.entry(*pos).or_default().insert(id);
                }
            }
        }
        sources
    }

    pub(crate) fn extend_busy_chunks(
        &self,
        world: &crate::world::World,
        captured: &[(Uuid, pumpkin_util::math::vector2::Vector2<i32>)],
        busy: &mut rustc_hash::FxHashSet<pumpkin_util::math::vector2::Vector2<i32>>,
    ) {
        if busy.is_empty() {
            return;
        }
        let path = &world.level.level_folder.dim_folder;
        // Replacing only the source loses a moved entity. Replacing only
        // its destination leaves two copies. Hold both ends transitively.
        let mut linked = rustc_hash::FxHashMap::default();
        for &(id, current) in captured {
            let Some(entry) = self.owned.get(&id) else {
                continue;
            };
            for (folder, pos) in &entry.records {
                if folder == path && *pos != current {
                    linked.entry(current).or_insert_with(Vec::new).push(*pos);
                    linked.entry(*pos).or_insert_with(Vec::new).push(current);
                }
            }
        }
        let mut pending = busy.iter().copied().collect::<Vec<_>>();
        while let Some(pos) = pending.pop() {
            if let Some(previous) = linked.remove(&pos) {
                pending.extend(previous.into_iter().filter(|pos| busy.insert(*pos)));
            }
        }
    }

    pub(crate) fn confirm_vehicle_records(
        &self,
        world: &crate::world::World,
        committed: &VehicleSnapshot,
        preserved: &VehicleSnapshot,
        live: &rustc_hash::FxHashSet<pumpkin_util::math::vector2::Vector2<i32>>,
    ) {
        if committed.is_empty() {
            return;
        }
        let path = &world.level.level_folder.dim_folder;
        self.owned.retain(|id, slot| {
            let pending = slot.claimed && !slot.destroyed && !slot.stored_with_player;
            let current = pending
                .then(|| world.get_entity_by_uuid(*id))
                .flatten()
                .map(|entity| {
                    let root = entity.get_entity().get_root_vehicle().unwrap_or(entity);
                    root.get_entity().chunk_pos.load()
                });
            // Private trees must retire the matching player-file source before forgetting it.
            if slot.stored_with_player {
                return true;
            }
            slot.records.retain(|(folder, pos)| {
                folder != path
                    || (pending
                        && (current != Some(*pos)
                            || preserved.get(pos).is_some_and(|ids| ids.contains(id))))
                    || !live.contains(pos)
                    || committed.get(pos).is_none_or(|ids| ids.contains(id))
            });
            slot.claimed || !slot.records.is_empty()
        });
    }

    fn pending_at(
        &self,
        id: Uuid,
        folder: &std::path::Path,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
    ) -> bool {
        !self.handbacks.is_empty()
            && self.handbacks.iter().any(|pending| {
                pending
                    .checkpoint
                    .as_ref()
                    .is_some_and(|(path, at)| path == folder && *at == pos)
                    && ids_of(pending.root.get_compound("Entity")).contains(&id)
            })
    }

    pub(crate) fn dormant_at(
        &self,
        world: &crate::world::World,
        id: Uuid,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
    ) -> bool {
        self.pending_at(id, &world.level.level_folder.dim_folder, pos)
            || self.owned.get(&id).is_some_and(|slot| {
                slot.dormant.as_ref().is_some_and(|(path, at)| {
                    *path == world.level.level_folder.dim_folder && *at == pos
                })
            })
    }

    pub(crate) fn retire_pruned_sources(
        &self,
        world: &crate::world::World,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
        ids: &[Uuid],
        remaining: &[Uuid],
    ) -> std::io::Result<()> {
        let _sources = self.vehicles.claim_sources(ids)?;
        self.retire_player_sources(world, pos, ids, remaining)?;
        for &id in ids {
            self.forget_pruned_record(world, id, pos);
        }
        Ok(())
    }

    fn retire_player_sources(
        &self,
        world: &crate::world::World,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
        ids: &[Uuid],
        remaining: &[Uuid],
    ) -> std::io::Result<()> {
        let players = {
            let owners = self
                .vehicles
                .owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ids.iter()
                .filter_map(|id| owners.get(id).map(|owner| owner.player))
                .collect::<rustc_hash::FxHashSet<_>>()
        };
        if players.is_empty() {
            return Ok(());
        }
        let source = NbtTag::Compound(self.source_tag(&world.level.level_folder.dim_folder, pos)?);
        vehicle_file_io(|| {
            for player in players {
                self.storage
                    .update_vehicle_sources(player, |root, sources| {
                        // A location covers the entire tree, including dismounted passengers.
                        if ids_of(root.get_compound("Entity"))
                            .iter()
                            .any(|id| remaining.contains(id))
                        {
                            return false;
                        }
                        let count = sources.len();
                        sources.retain(|entry| entry != &source);
                        sources.len() != count
                    })?;
            }
            Ok(())
        })
    }

    fn forget_pruned_record(
        &self,
        world: &crate::world::World,
        id: Uuid,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
    ) {
        self.owned.remove_if_mut(&id, |_, slot| {
            slot.records
                .remove(&(world.level.level_folder.dim_folder.clone(), pos));
            !slot.claimed
                && (slot.records.is_empty() || (slot.dormant.is_some() && slot.records.len() == 1))
        });
    }

    /// The final dimension save has finished. Remove old copies while its
    /// region storage is still available, preserving dormant vehicles.
    pub(crate) async fn finish_vehicle_dimension(
        &self,
        world: &crate::world::World,
    ) -> std::io::Result<()> {
        let server = world
            .server
            .upgrade()
            .ok_or_else(|| std::io::Error::other("Missing vehicle server"))?;
        let stale = self.stale_vehicle_records(world, None);
        let mut transferred = Vec::new();
        for &id in stale.values().flatten() {
            if self
                .owned
                .get(&id)
                .is_some_and(|slot| slot.destroyed || slot.stored_with_player)
            {
                continue;
            }
            // An online rider can already own a synchronized private tree.
            // Otherwise prove the destination before closing its old storage.
            let private = server
                .worlds
                .load()
                .iter()
                .find_map(|other| other.get_entity_by_uuid(id))
                .is_some_and(|entity| {
                    let root = entity.get_entity().get_root_vehicle().unwrap_or(entity);
                    crate::entity::PassengerTree::capture(root).saved_by_player()
                });
            if !private {
                transferred.push(id);
            }
        }
        if !transferred.is_empty() {
            transferred.sort_unstable();
            transferred.dedup();
            Self::checkpoint_nodes(&server, &transferred, None).await?;
        }
        for ((_, pos), mut ids) in stale {
            ids.retain(|id| transferred.binary_search(id).is_err());
            if !ids.is_empty() {
                world.prune_vehicle_records(pos, &ids).await?;
            }
        }
        Ok(())
    }

    /// An unload only proves replacements for the UUIDs just made dormant.
    /// Other dormant chunks may still have unsynchronized edits.
    pub(crate) fn stale_after_unload(
        &self,
        world: &crate::world::World,
        unloaded: &[pumpkin_util::math::vector2::Vector2<i32>],
    ) -> rustc_hash::FxHashMap<ChunkLocation, Vec<Uuid>> {
        let path = &world.level.level_folder.dim_folder;
        let mut stale = rustc_hash::FxHashMap::default();
        for entry in &self.owned {
            if !entry.claimed || entry.stored_with_player || entry.records.is_empty() {
                continue;
            }
            if !entry.destroyed
                && !entry
                    .dormant
                    .as_ref()
                    .is_some_and(|(folder, pos)| folder == path && unloaded.contains(pos))
            {
                continue;
            }
            for location in &entry.records {
                if Some(location) != entry.dormant.as_ref() {
                    stale
                        .entry(location.clone())
                        .or_insert_with(Vec::new)
                        .push(*entry.key());
                }
            }
        }
        stale
    }

    pub(crate) fn stale_vehicle_records(
        &self,
        world: &crate::world::World,
        snapshot: Option<&VehicleSnapshot>,
    ) -> rustc_hash::FxHashMap<ChunkLocation, Vec<Uuid>> {
        let path = &world.level.level_folder.dim_folder;
        let mut stale = rustc_hash::FxHashMap::default();
        for entry in &self.owned {
            if !entry.claimed {
                continue;
            }
            let id = *entry.key();
            // A partial or busy capture cannot prove a replacement. Preserve
            // the synchronized location even if the entity has moved again.
            let recorded = |location: &ChunkLocation| {
                &location.0 == path
                    && snapshot.is_some_and(|chunks| {
                        chunks.get(&location.1).is_some_and(|ids| ids.contains(&id))
                    })
            };
            // Sync also flushes dirty dormant chunks. A completed logout
            // publishes the private tree before retiring its live nodes.
            let retired = entry.destroyed || entry.stored_with_player;
            if snapshot.is_some()
                && !retired
                && (entry.records.len() < 2
                    || !(entry
                        .dormant
                        .as_ref()
                        .is_some_and(|(folder, _)| folder == path)
                        || entry.records.iter().any(recorded)))
            {
                continue;
            }
            let live = if snapshot.is_none() {
                world.get_entity_by_uuid(id).map(|vehicle| {
                    let root = vehicle.get_entity().get_root_vehicle().unwrap_or(vehicle);
                    root.get_entity().chunk_pos.load()
                })
            } else {
                None
            };
            for location in &entry.records {
                if ((snapshot.is_some() && !retired) || &location.0 == path)
                    && (retired || !recorded(location))
                    && !self.pending_at(id, &location.0, location.1)
                    && Some(location) != entry.dormant.as_ref()
                    && Some(location.1) != live
                {
                    stale
                        .entry(location.clone())
                        .or_insert_with(Vec::new)
                        .push(id);
                }
            }
        }
        stale
    }

    pub(crate) fn close_vehicle_dimension(&self, world: &crate::world::World) {
        let path = &world.level.level_folder.dim_folder;
        self.owned.retain(|_, slot| {
            if !slot.claimed {
                slot.records.retain(|(folder, _)| folder != path);
                return !slot.records.is_empty();
            }
            if !slot.stored_with_player
                && let Some(location) = slot.records.iter().find(|(folder, _)| folder == path)
            {
                slot.dormant = Some(location.clone());
            }
            true
        });
    }

    pub(crate) fn track_departing_node(&self, entity: &crate::entity::Entity) {
        if !self.storage.is_save_enabled() {
            return;
        }
        let mut slot = self.owned.entry(entity.entity_uuid).or_default();
        slot.claimed = true;
        // A concurrent destruction may already have passed record_destruction
        // while waiting for the riding lock to finish unlinking.
        if entity
            .removal_reason
            .load()
            .is_some_and(|reason| reason.should_destroy())
        {
            slot.destroyed = true;
            slot.dormant = None;
            let pos = entity.chunk_pos.load();
            let world = entity.world.load();
            if !world.level.is_entity_chunk_refused(pos) {
                slot.records
                    .insert((world.level.level_folder.dim_folder.clone(), pos));
            }
        }
    }

    pub(crate) fn record_destruction(
        &self,
        world: &crate::world::World,
        entity: &crate::entity::Entity,
    ) {
        // A checkpoint can be serializing a new passenger before it has
        // registered the captured tree. Keep its old locations until the
        // checkpoint claims them or a full chunk replacement retires them.
        self.owned.remove_if_mut(&entity.entity_uuid, |_, slot| {
            if !slot.claimed {
                return self
                    .vehicles
                    .checkpointing
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty();
            }
            slot.destroyed = true;
            slot.dormant = None;
            let pos = entity.chunk_pos.load();
            if !world.level.is_entity_chunk_refused(pos) {
                slot.records
                    .insert((world.level.level_folder.dim_folder.clone(), pos));
            }
            false
        });
    }

    pub(crate) fn remember_members(&self, player: Uuid, members: &rustc_hash::FxHashSet<Uuid>) {
        // Only captured trees have a tracked lifetime and can become
        // visible on disk. A queued snapshot alone guarantees neither.
        if !members.is_empty() {
            self.vehicles
                .pending_members
                .entry(player)
                .or_default()
                .extend(members.iter().copied());
        }
    }

    pub(crate) fn archive_dismount(
        &self,
        player: Uuid,
        trees: &[(crate::entity::PassengerTree, NbtCompound)],
    ) -> std::io::Result<()> {
        // A handback leaves only Attach in the player file. Preserve the
        // latest cargo too, before retiring any older world records.
        self.storage
            .archive_dismount(player, trees.iter().map(|(_, record)| record))?;
        error!("Archived vehicle data for {player} because the destination chunk is unreadable");
        Ok(())
    }

    fn retirement_locations(&self, ids: &[Uuid]) -> std::collections::HashSet<ChunkLocation> {
        let mut locations = std::collections::HashSet::new();
        for id in ids {
            if let Some(slot) = self.owned.get(id) {
                locations.extend(slot.records.iter().cloned());
            }
        }
        locations
    }

    // Private ownership can outlive the in-memory chunk index. Save its old
    // locations with the same generation, before a second checkpoint can exist.
    fn remember_sources(&self, root: &mut NbtCompound, ids: &[Uuid]) -> std::io::Result<()> {
        let mut sources = Vec::new();
        for (path, pos) in self.retirement_locations(ids) {
            sources.push(NbtTag::Compound(self.source_tag(&path, pos)?));
        }
        if !sources.is_empty() {
            root.put_list("PumpkinRetire", sources);
        }
        Ok(())
    }

    fn source_tag(
        &self,
        path: &std::path::Path,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
    ) -> std::io::Result<NbtCompound> {
        let folder = self
            .storage
            .get_data_path()
            .ancestors()
            .nth(2)
            .and_then(|base| path.strip_prefix(base).ok())
            .and_then(std::path::Path::to_str)
            .ok_or_else(|| std::io::Error::other("Unknown vehicle dimension"))?;
        let mut source = NbtCompound::new();
        source.put_string("Dimension", folder.to_owned());
        source.put_int("X", pos.x);
        source.put_int("Z", pos.y);
        Ok(source)
    }

    pub(crate) fn protect_world_sources(
        &self,
        world: &crate::world::World,
        captured: &rustc_hash::FxHashMap<Uuid, pumpkin_util::math::vector2::Vector2<i32>>,
        refused: &mut rustc_hash::FxHashSet<pumpkin_util::math::vector2::Vector2<i32>>,
    ) {
        let path = &world.level.level_folder.dim_folder;
        let mut sources = rustc_hash::FxHashSet::default();
        {
            let owners = self
                .vehicles
                .owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (id, pos) in captured {
                if let Some(owner) = owners.get(id)
                    && !self.owned.get(id).is_some_and(|slot| {
                        slot.records
                            .iter()
                            .any(|(folder, at)| folder == path && at == pos)
                    })
                {
                    sources.insert((owner.player, *pos));
                }
            }
        }
        // The player save can fail or roll back after a concurrent world save.
        // Make its previous primary aware of the source before exposing it.
        for (player, pos) in sources {
            if let Err(error) = self
                .source_tag(path, pos)
                .and_then(|source| self.storage.record_vehicle_source(player, source))
            {
                error!("Cannot preserve vehicle source for {player} at {pos:?}: {error}");
                refused.insert(pos);
            }
        }
    }

    pub(crate) fn handback_sources(
        &self,
        player: Uuid,
        ids: &[Uuid],
        destination: Option<&ChunkLocation>,
    ) -> Result<rustc_hash::FxHashMap<ChunkLocation, Vec<Uuid>>, String> {
        let owned = {
            let owners = self
                .vehicles
                .owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ids.iter()
                .copied()
                .filter(|id| owners.get(id).is_some_and(|owner| owner.player == player))
                .collect::<Vec<_>>()
        };
        let mut stale = rustc_hash::FxHashMap::default();
        if owned.is_empty() {
            return Ok(stale);
        }
        let mut locations = self.retirement_locations(&owned);
        let data = self
            .load_data(&player)
            .map_err(|e| e.to_string())?
            .ok_or("Missing vehicle owner")?;
        if let Some(root) = data.get_compound("RootVehicle")
            && root.get("PumpkinRetire").is_some()
        {
            let base = self
                .storage
                .get_data_path()
                .ancestors()
                .nth(2)
                .ok_or("Missing level folder")?;
            for tag in root
                .get_list("PumpkinRetire")
                .ok_or("Invalid vehicle sources")?
            {
                let source = tag.extract_compound().ok_or("Invalid vehicle source")?;
                let folder = source
                    .get_string("Dimension")
                    .ok_or("Missing source dimension")?;
                if !std::path::Path::new(folder)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                {
                    return Err("Invalid source dimension".into());
                }
                // Only matches against loaded world folders, never opens a supplied path.
                let pos = pumpkin_util::math::vector2::Vector2::new(
                    source.get_int("X").ok_or("Missing source X")?,
                    source.get_int("Z").ok_or("Missing source Z")?,
                );
                locations.insert((base.join(folder), pos));
            }
        }
        for location in locations {
            if Some(&location) != destination {
                stale.insert(location, owned.clone());
            }
        }
        Ok(stale)
    }

    pub(crate) fn carry_handbacks(
        &self,
        world: &crate::world::World,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
        records: &mut Vec<NbtCompound>,
    ) {
        if self.handbacks.is_empty() {
            return;
        }
        for pending in &self.handbacks {
            if let Some((folder, at)) = &pending.checkpoint
                && *at == pos
                && *folder == world.level.level_folder.dim_folder
                && let Some(tree) = pending.root.get_compound("Entity")
            {
                let ids = ids_of(Some(tree));
                filter_vehicle_records(records, |id| !ids.contains(&id));
                records.push(tree.clone());
            }
        }
    }

    pub(crate) fn remember_checkpoint(
        &self,
        world: &crate::world::World,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
        ids: &[Uuid],
    ) {
        for id in ids {
            self.owned
                .entry(*id)
                .or_default()
                .records
                .insert((world.level.level_folder.dim_folder.clone(), pos));
        }
    }

    /// Give an imported tree the same recovery guarantees as a saved ride
    /// before writing a second copy into the world.
    pub(crate) fn claim_import(&self, player: Uuid, ids: &[Uuid]) -> Result<(), PlayerDataError> {
        if ids.iter().all(|id| self.has_vehicle_claim(*id)) {
            return Ok(());
        }
        let _sources = self.vehicles.claim_sources(ids)?;
        let mut data = self
            .load_data(&player)?
            .ok_or_else(|| std::io::Error::other("Missing vehicle owner"))?;
        let Some(NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle") else {
            return Err(std::io::Error::other("Missing imported vehicle").into());
        };
        if ids_of(root.get_compound("Entity")) != ids {
            return Err(std::io::Error::other("Imported vehicle changed").into());
        }
        root.put_bool("PumpkinOwned", true);
        self.remember_sources(root, ids)?;
        let save = self
            .storage
            .begin_save(player)
            .ok_or_else(|| std::io::Error::other("Player saving disabled"))?;
        let mut claimed = false;
        vehicle_file_io(|| {
            save.publish_if(data, |publish| {
                self.vehicles.publish(player, ids, &mut || {
                    let synced = publish()?;
                    for id in ids {
                        self.owned.entry(*id).or_default().mark_stored_with_player();
                    }
                    claimed = true;
                    Ok(synced)
                })
            })
        })?;
        if !claimed {
            return Err(std::io::Error::other("Superseded vehicle import").into());
        }
        Ok(())
    }

    pub(crate) fn prepare_rejection(
        &self,
        id: Uuid,
    ) -> std::io::Result<impl FnOnce() -> std::io::Result<()> + '_> {
        let archive = self
            .handbacks
            .get(&id)
            .is_none_or(|pending| pending.checkpoint.is_some())
            .then(|| self.storage.prepare_vehicle_archive(id))
            .transpose()?;
        Ok(move || {
            if let Some(archive) = archive {
                archive()?;
                error!(
                    "Archived unsupported vehicle for {id} in {}",
                    self.storage.get_data_path().display()
                );
            }
            Ok(())
        })
    }

    pub(crate) fn return_vehicle(
        &self,
        player: &Player,
        target: Option<(uuid::Uuid, ChunkLocation)>,
        ids: &[uuid::Uuid],
    ) -> Result<(), PlayerDataError> {
        let id = player.gameprofile.id;
        let mut data = self
            .load_data(&id)?
            .ok_or_else(|| std::io::Error::other("Missing vehicle owner"))?;
        let attach = target.as_ref().map(|(attach, _)| *attach);
        let Some(NbtTag::Compound(root)) = data.child_tags.remove("RootVehicle") else {
            return Err(std::io::Error::other("Missing vehicle source").into());
        };
        if let Some(attach) = attach {
            let mut link = NbtCompound::new();
            link.put_uuid("Attach", attach);
            data.put_compound("RootVehicle", link);
        }
        let save = self
            .storage
            .begin_save(id)
            .ok_or_else(|| std::io::Error::other("Player saving disabled"))?;
        let mut published = false;
        let result = vehicle_file_io(|| save.publish_visible(data, || published = true));
        if !published {
            result?;
            return Err(std::io::Error::other("Superseded vehicle handback").into());
        }
        #[cfg(test)]
        let result = if self
            .vehicles
            .fail_sync
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            Err(std::io::Error::other("Injected handback sync failure").into())
        } else {
            result
        };
        if let Err(error) = result {
            // Keep the checkpoint hidden and recoverable until a durable retry.
            self.handbacks.insert(
                id,
                PendingHandback {
                    root,
                    checkpoint: target.map(|(_, location)| location),
                },
            );
            return Err(error);
        }
        self.handbacks.remove(&id);
        if attach.is_some() {
            for uuid in ids {
                let mut slot = self.owned.entry(*uuid).or_default();
                slot.claimed = true;
                slot.stored_with_player = false;
                slot.dormant = None;
            }
        }
        let mut owners = self
            .vehicles
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if attach.is_some() {
            // The first player-only save after login must refresh returned
            // cargo even if the rider dismounted before the next autosave.
            self.vehicles
                .pending_members
                .entry(id)
                .or_default()
                .extend(ids.iter().copied());
        } else {
            // An archived graph will never return to world storage. Only
            // settle nodes owned by this file, since rejected imports can
            // also contain UUIDs belonging to another rider.
            self.vehicles.pending_members.retain(|_, pending| {
                pending.retain(|uuid| owners.get(uuid).is_none_or(|owner| owner.player != id));
                !pending.is_empty()
            });
        }
        owners.retain(|_, owner| owner.player != id);
        drop(owners);
        player.persisted_tree.store(None);
        player.await_world_vehicle(attach);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn fail_next_vehicle_sync(&self) {
        self.vehicles
            .fail_sync
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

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
            vehicles: Arc::default(),
            unsettled: dashmap::DashMap::new(),
            owned: dashmap::DashMap::new(),
            handbacks: dashmap::DashMap::new(),
            duplicates: Mutex::default(),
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
        let id = player.gameprofile.id;
        let mut data = NbtCompound::new();
        player.write_nbt(&mut data);
        let departing = ids_of(
            data.get_compound("RootVehicle")
                .and_then(|root| root.get_compound("Entity")),
        );
        let mut delays = [10, 20, 40, 80, 160, 320].into_iter();
        loop {
            match self.save_departure(player, data.clone()) {
                Ok(()) => {
                    self.unsettled.remove(&id);
                    return Ok(());
                }
                Err(PlayerDataError::Io(error))
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && !delays.as_slice().is_empty() =>
                {
                    if let Some(ms) = delays.next() {
                        std::thread::sleep(Duration::from_millis(ms));
                    }
                }
                Err(error) => {
                    let mut ids = self
                        .vehicles
                        .obligations(id, player.persisted_tree.load_full().as_deref());
                    ids.extend_from_slice(&departing);
                    ids.sort_unstable();
                    ids.dedup();
                    if !ids.is_empty()
                        || self.vehicles.pending_members.contains_key(&id)
                        || matches!(&error, PlayerDataError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
                    {
                        // A later rider must not embed this tree until we can
                        // finalize the former rider's inventory. If another
                        // file already owns it, that file is the checkpoint.
                        let mut owners = self
                            .vehicles
                            .owners
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        ids.retain(|uuid| {
                            owners
                                .entry(*uuid)
                                .or_insert(VehicleOwner {
                                    player: id,
                                    durable: false,
                                })
                                .player
                                == id
                        });
                        drop(owners);
                        data.child_tags.remove("RootVehicle");
                        self.unsettled.insert(
                            id,
                            Arc::new(Departure {
                                ids,
                                data,
                                settlement: tokio::sync::Mutex::new(()),
                            }),
                        );
                        error!(
                            "Session {id} not saved; keeping its last coherent vehicle and inventory until checkpoint: {error}"
                        );
                    }
                    return Err(error);
                }
            }
        }
    }

    pub(crate) async fn settle_departure(
        &self,
        server: &Server,
        id: Uuid,
    ) -> Result<(), PlayerDataError> {
        let Some(departure) = self.unsettled.get(&id).map(|entry| entry.clone()) else {
            return Ok(());
        };
        let _guard = departure.settlement.lock().await;
        if !self
            .unsettled
            .get(&id)
            .is_some_and(|entry| Arc::ptr_eq(&entry, &departure))
        {
            return Ok(());
        }
        let _checkpoint = self.vehicles.begin_checkpoint(id)?;
        let mut ids = departure.ids.clone();
        self.vehicles.include_pending(id, &mut ids);
        Self::checkpoint_nodes(server, &ids, Some(id)).await?;
        let save = self
            .storage
            .begin_save(id)
            .ok_or_else(|| std::io::Error::other("Player saving disabled"))?;
        let mut done = false;
        vehicle_file_io(|| {
            save.publish_if(departure.data.clone(), |publish| {
                self.vehicles.publish(id, &[], publish)?;
                done = true;
                Ok(())
            })
        })?;
        if !done {
            return Err(std::io::Error::other("Departure superseded").into());
        }
        self.vehicles.pending_members.remove(&id);
        self.unsettled
            .remove_if(&id, |_, current| Arc::ptr_eq(current, &departure));
        Ok(())
    }

    pub(crate) async fn settle_departures(&self, server: &Server) -> Result<(), String> {
        let ids: Vec<_> = self.unsettled.iter().map(|entry| *entry.key()).collect();
        let mut result = Ok(());
        for id in ids {
            if let Err(error) = self.settle_departure(server, id).await {
                result = Err(format!("Unsettled vehicle for {id}: {error}"));
            }
        }
        result
    }

    fn save_departure(&self, player: &Player, mut nbt: NbtCompound) -> Result<(), PlayerDataError> {
        let id = player.gameprofile.id;
        let Some(NbtTag::Compound(root)) = nbt.child_tags.get_mut("RootVehicle") else {
            if let Some(save) = self.storage.begin_save(id) {
                Self::write_snapshot(player, save, nbt, &self.vehicles, true)?;
            }
            return Ok(());
        };
        let Some(tree) = root.get_compound("Entity").cloned() else {
            if let Some(save) = self.storage.begin_save(id) {
                Self::write_snapshot(player, save, nbt, &self.vehicles, true)?;
            }
            return Ok(());
        };
        root.put_bool("PumpkinOwned", true);
        let _transfer = TreeTransfer::new(player);
        let mut corrected = nbt.clone();
        corrected.child_tags.remove("RootVehicle");
        if self.vehicles.stale.contains_key(&id) || self.vehicle_marker(&id).try_exists()? {
            self.vehicles.stale.insert(id, self.vehicle_marker(&id));
            if let Some(save) = self.storage.begin_save(id) {
                Self::write_snapshot(player, save, corrected.clone(), &self.vehicles, true)?;
            }
        }
        let Some(save) = self.storage.begin_save(id) else {
            return Ok(());
        };
        let mut retired = None;
        let ids = ids_of(Some(&tree));
        if !self.vehicles.release_prior(player, &ids) {
            Self::write_snapshot(player, save, corrected, &self.vehicles, true)?;
            return Ok(());
        }
        let checkpoint = self.vehicles.begin_checkpoint(id)?;
        Self::checkpoint_previous(player, Some(&tree), &self.vehicles, &[], None)?;
        let world = player.world();
        let writer = Self::prepare_publication(&world, &self.vehicles, &mut nbt)?;
        let publication = save.publish_if(nbt, |publish| {
            let mut result = Ok(());
            retired = player.claim_disconnect(&tree, || {
                result = self.vehicles.publish_vehicle(player, &ids, publish);
                if result.is_err() {
                    return false;
                }
                for &uuid in &ids {
                    self.owned
                        .entry(uuid)
                        .or_default()
                        .mark_stored_with_player();
                }
                true
            });
            result
        });
        drop(writer);
        let oversized = matches!(publication, Err(PlayerDataError::TooLarge));
        if !oversized {
            publication?;
        }
        if let Some(nodes) = retired {
            self.vehicles.pending_members.remove(&id);
            drop(checkpoint);
            let world = player.world();
            for node in nodes.iter().rev() {
                world.finish_removal(
                    node.as_ref(),
                    crate::entity::RemovalReason::UnloadedWithPlayer,
                );
            }
        } else {
            player.reject_disconnect_tree();
            drop(checkpoint);
            if let Some(save) = self.storage.begin_save(id) {
                Self::write_snapshot_with_extra(
                    player,
                    save,
                    corrected,
                    &self.vehicles,
                    true,
                    if oversized { ids } else { Vec::new() },
                )?;
            }
        }
        Ok(())
    }

    fn vehicle_marker(&self, id: &uuid::Uuid) -> PathBuf {
        self.storage
            .get_player_data_path(id)
            .with_extension("stale-vehicle")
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
                    if !player.client.can_save_player_data() {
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
            let stale = self.vehicles.clone();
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
        self.resolve_duplicate_vehicles(*uuid)?;
        let result = self.storage.load_player_data(uuid);

        match result {
            Ok((should_load, mut data)) => {
                // A failed first save can leave a marker without a player file.
                // Remember it too, so the first successful save can clear it.
                let marker = self.vehicle_marker(uuid);
                if self.storage.is_save_enabled()
                    && (self.vehicles.stale.contains_key(uuid)
                        || marker.try_exists().inspect_err(|error| {
                            error!("Cannot verify vehicle ownership for {uuid}: {error}");
                        })?)
                {
                    self.vehicles.stale.insert(*uuid, marker);
                    data.child_tags.remove("RootVehicle");
                } else if should_load && let Some(pending) = self.handbacks.get(uuid) {
                    data.put_compound("RootVehicle", pending.root.clone());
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
        if !self.storage.is_save_enabled() || !player.client.can_save_player_data() {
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

        Self::write_snapshot(player, save, nbt, &self.vehicles, leaving)
    }

    fn vehicle_location(server: &Server, id: Uuid) -> std::io::Result<VehicleLocationSnapshot> {
        let worlds = server.worlds.load_full();
        let storage = &server.player_data_storage;
        for world in worlds.iter() {
            if let Some(entity) = world.get_entity_by_uuid(id) {
                let root = entity.get_entity().get_root_vehicle().unwrap_or(entity);
                let location = (
                    world.level.level_folder.dim_folder.clone(),
                    root.get_entity().chunk_pos.load(),
                );
                return Ok((Some(location), Some(root.get_entity().entity_uuid)));
            }
        }
        if let Some(slot) = storage.owned.get(&id) {
            if slot.dormant.is_none() && !slot.destroyed {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "Vehicle transfer in progress",
                ));
            }
            return Ok((slot.dormant.clone(), None));
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "Missing vehicle location",
        ))
    }

    async fn checkpoint_nodes(
        server: &Server,
        ids: &[Uuid],
        player: Option<Uuid>,
    ) -> std::io::Result<Vec<(crate::entity::PassengerTree, NbtCompound)>> {
        let mut cargo = Vec::new();
        let mut expected = ids
            .iter()
            .map(|id| Ok((*id, Self::vehicle_location(server, *id)?)))
            .collect::<std::io::Result<rustc_hash::FxHashMap<_, _>>>()?;
        let worlds = server.worlds.load_full();
        for world in worlds.iter() {
            let written = world
                .checkpoint_dismount(ids, player, &mut cargo)
                .await
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::WouldBlock, error))?;
            // A former passenger can now have another parent, and new
            // passengers may have boarded since the player's previous save.
            // Verify every serialized member against its captured root.
            for (id, (pos, root)) in written {
                let location = (
                    Some((world.level.level_folder.dim_folder.clone(), pos)),
                    Some(root),
                );
                if expected
                    .insert(id, location.clone())
                    .is_some_and(|prior| prior != location)
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "Vehicle changed during checkpoint",
                    ));
                }
            }
        }
        Self::prune_checkpoint(server, &expected).await?;
        Ok(cargo)
    }

    async fn prune_checkpoint(
        server: &Server,
        captured: &rustc_hash::FxHashMap<Uuid, VehicleLocationSnapshot>,
    ) -> std::io::Result<()> {
        let worlds = server.worlds.load_full();
        let storage = &server.player_data_storage;
        // Never prune the durable copy using a new, unsaved live location.
        let verify = || -> std::io::Result<()> {
            for (id, expected) in captured {
                if Self::vehicle_location(server, *id)? != *expected {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "Vehicle moved during checkpoint",
                    ));
                }
            }
            Ok(())
        };
        verify()?;
        for (id, (current, _)) in captured {
            let Some(slot) = storage.owned.get(id) else {
                continue;
            };
            let stale: Vec<_> = slot
                .records
                .iter()
                .filter(|location| Some(*location) != current.as_ref())
                .cloned()
                .collect();
            drop(slot);
            for (path, pos) in stale {
                let world = worlds
                    .iter()
                    .find(|world| world.level.level_folder.dim_folder == path)
                    .ok_or_else(|| std::io::Error::other("Missing vehicle dimension"))?;
                world.prune_vehicle_records(pos, &[*id]).await?;
            }
        }
        verify()
    }

    fn checkpoint_previous(
        player: &Player,
        next: Option<&NbtCompound>,
        state: &VehicleWrites,
        extra: &[Uuid],
        online_snapshot: Option<&NbtCompound>,
    ) -> Result<VehicleCheckpoint, PlayerDataError> {
        let previous = player.persisted_tree.load_full();
        let next_ids = ids_of(next);
        let mut ids = state.obligations(player.gameprofile.id, previous.as_deref());
        ids.extend_from_slice(extra);
        ids.sort_unstable();
        ids.dedup();
        state.include_pending(player.gameprofile.id, &mut ids);
        ids.retain(|id| !next_ids.contains(id));
        let verified = if ids.is_empty() {
            None
        } else {
            let world = player.world();
            let server = world
                .server
                .upgrade()
                .ok_or_else(|| std::io::Error::other("Missing vehicle world"))?;
            let checkpoint = || {
                server.runtime.block_on(Self::checkpoint_nodes(
                    &server,
                    &ids,
                    Some(player.gameprofile.id),
                ))
            };
            Some(
                match tokio::runtime::Handle::try_current().map(|handle| handle.runtime_flavor()) {
                    Ok(tokio::runtime::RuntimeFlavor::MultiThread) => {
                        tokio::task::block_in_place(checkpoint)?
                    }
                    Ok(_) => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            "Vehicle checkpoint needs an I/O worker",
                        )
                        .into());
                    }
                    Err(_) => checkpoint()?,
                },
            )
        };
        let inventories = online_snapshot
            .filter(|_| {
                verified.is_some()
                    || next.is_some()
                    || state.stale.contains_key(&player.gameprofile.id)
            })
            .map(|nbt| {
                let mut saved = NbtCompound::new();
                for key in ["Inventory", "EnderItems"] {
                    if let Some(value) = nbt.get(key) {
                        saved.put(key, value.clone());
                    }
                }
                saved
            });
        Ok(VehicleCheckpoint {
            previous,
            cargo: verified.unwrap_or_default(),
            inventories,
        })
    }

    fn write_snapshot(
        player: &Player,
        save: pumpkin_world::data::player_data::PlayerSave,
        nbt: NbtCompound,
        state: &VehicleWrites,
        leaving: bool,
    ) -> Result<bool, PlayerDataError> {
        Self::write_snapshot_with_extra(player, save, nbt, state, leaving, Vec::new())
    }

    // Avoid cloning the oversized tree for the player-only fallback.
    fn without_vehicle(nbt: &mut NbtCompound) -> NbtCompound {
        let root = nbt.child_tags.remove("RootVehicle");
        let player_only = nbt.clone();
        if let Some(root) = root {
            nbt.put("RootVehicle", root);
        }
        player_only
    }

    // A world save can add a new source after the rider snapshot was
    // captured. Refresh the list under the same writer that installs chunk
    // records and hold it through publication, without waiting on a busy save.
    fn prepare_publication<'a>(
        world: &'a crate::world::World,
        state: &'a VehicleWrites,
        nbt: &mut NbtCompound,
    ) -> std::io::Result<Option<VehiclePublication<'a>>> {
        let Some(NbtTag::Compound(root)) = nbt.child_tags.get_mut("RootVehicle") else {
            return Ok(None);
        };
        let Some(tree) = root.get_compound("Entity") else {
            return Ok(None);
        };
        let writer = world.try_vehicle_publication()?;
        let server = world
            .server
            .upgrade()
            .ok_or_else(|| std::io::Error::other("Missing vehicle server"))?;
        let ids = ids_of(Some(tree));
        let sources = state.claim_sources(&ids)?;
        server.player_data_storage.remember_sources(root, &ids)?;
        Ok(Some(VehiclePublication {
            _dimension: writer,
            _sources: sources,
        }))
    }

    fn snapshot_vehicle(
        player: &Player,
        nbt: &mut NbtCompound,
        state: &VehicleWrites,
        leaving: bool,
    ) -> Option<Arc<NbtCompound>> {
        let mut tree = None;
        if let Some(NbtTag::Compound(root)) = nbt.child_tags.get_mut("RootVehicle") {
            if let Some(saved) = root.get_compound("Entity")
                && (leaving || player.with_saved_vehicle(saved, |_| ()).is_some())
                && state.release_prior(player, &ids_of(Some(saved)))
            {
                tree = Some(Arc::new(saved.clone()));
                root.put_bool("PumpkinOwned", true);
            } else {
                root.child_tags.remove("Entity");
            }
        }
        tree
    }

    fn write_snapshot_with_extra(
        player: &Player,
        save: pumpkin_world::data::player_data::PlayerSave,
        mut nbt: NbtCompound,
        state: &VehicleWrites,
        leaving: bool,
        mut relinquished: Vec<Uuid>,
    ) -> Result<bool, PlayerDataError> {
        // Java saves the root and its non-player passengers with the sole
        // rider. A busy inventory cannot provide a reliable cargo snapshot.
        // A legacy marker suppresses the entire attachment on startup. First
        // checkpoint the live tree and publish a clean primary. Only a later
        // generation may assume ownership after durable marker removal.
        let marked = state.stale.contains_key(&player.gameprofile.id);
        if marked {
            relinquished.extend(ids_of(
                nbt.get_compound("RootVehicle")
                    .and_then(|root| root.get_compound("Entity")),
            ));
            nbt.child_tags.remove("RootVehicle");
        }
        let tree = Self::snapshot_vehicle(player, &mut nbt, state, leaving);
        if !leaving && player.is_disconnecting() {
            return Ok(false);
        }
        let transfer = TreeTransfer::new(player);
        // A failed or superseded publication must leave all captured nodes
        // available to the next writer, including a player-only fallback.
        let checkpoint = state.begin_checkpoint(player.gameprofile.id)?;
        let checked = Self::checkpoint_previous(
            player,
            tree.as_deref(),
            state,
            &relinquished,
            (!leaving).then_some(&nbt),
        )?;
        let fallback = tree
            .as_ref()
            .map(|tree| (ids_of(Some(tree)), Self::without_vehicle(&mut nbt)));
        #[cfg(test)]
        {
            let hook = state.before_publish.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let world = player.world();
        let writer = Self::prepare_publication(&world, state, &mut nbt)?;
        let mut committed = false;
        let mut cleanup = Ok(());
        let publication = save.publish_if(nbt, |publish| {
            if !leaving && player.is_disconnecting() {
                return Ok(());
            }
            let previous = &checked.previous;
            let current = player.persisted_tree.load_full();
            if !matches!((previous, &current), (None, None))
                && !previous
                    .as_ref()
                    .zip(current.as_ref())
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
            {
                return Err(std::io::Error::other(
                    "Vehicle ownership changed during save",
                ));
            }
            let ids = ids_of(tree.as_deref());
            let mut commit =
                || checked.publish(player, || state.publish_vehicle(player, &ids, publish));
            if !leaving && let Some(saved) = tree.as_deref() {
                player
                    .with_saved_vehicle(saved, |tree| {
                        // A rejected snapshot must not claim an already unloaded boat.
                        // Track removal under the riding lock before publishing.
                        if let Some(server) = player.world().server.upgrade() {
                            tree.track_vehicle(&server.player_data_storage);
                        }
                        commit()
                    })
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            "Vehicle changed before player save",
                        )
                    })??;
            } else {
                commit()?;
            }
            player.persisted_tree.store(tree);
            committed = true;
            cleanup = state.clear_marker(player, leaving);
            Ok(())
        });
        drop(transfer);
        drop(writer);
        if matches!(publication, Err(PlayerDataError::TooLarge))
            && let Some((ids, player_only)) = fallback
        {
            drop(checkpoint);
            return Self::write_snapshot_with_extra(player, save, player_only, state, leaving, ids);
        }
        publication?;
        if committed {
            state.pending_members.remove(&player.gameprofile.id);
        }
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
    async fn second_rider_cannot_strand_a_failed_first_departure() -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        for earlier in [false, true] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (first, _peer) = java_rider(&server, &world, "First")?;
            let (second, _watcher) = java_rider(&server, &world, "Second")?;
            let id = first.gameprofile.id;
            let boat = mount_boat(&first);
            let hull = boat.get_entity();
            first
                .inventory()
                .set_held_item(ItemStack::new(1, &Item::DIAMOND));
            first.remove().await;
            let board = || -> TestResult {
                assert!(hull.add_passenger_forced(boat.clone(), second.clone()));
                disk.extract_data_and_save_player(&second)?;
                Ok(())
            };
            if earlier {
                board()?;
            }
            let blocked = disk.storage.get_player_data_path(&id).with_extension("tmp");
            std::fs::create_dir(&blocked)?;
            assert!(disk.handle_player_leave(&first).is_err());
            std::fs::remove_dir(blocked)?;
            if !earlier {
                board()?;
            }
            let embedded = || -> TestResult<bool> {
                Ok(disk
                    .load_data(&second.gameprofile.id)?
                    .unwrap()
                    .get_compound("RootVehicle")
                    .and_then(|root| root.get("Entity"))
                    .is_some())
            };
            assert_eq!(embedded()?, earlier);
            second.remove().await;
            disk.handle_player_leave(&second)?;
            disk.settle_departure(&server, id).await?;
            let data = disk.load_data(&id)?.unwrap();
            assert!(data.get("RootVehicle").is_none());
            assert_eq!(data.get_list("Inventory").unwrap().len(), 1);
            world.save().await?;
            let (_reader, reopened) = vehicle_world(&folder).await?;
            let chunk = reopened.level.get_entity_chunk(hull.chunk_pos.load()).await;
            let copies = chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .filter(|record| record.get_uuid("UUID") == Some(hull.entity_uuid))
                .count();
            assert_eq!(copies + usize::from(embedded()?), 1);
            reopened.level.shutdown().await;
            world.level.shutdown().await;
        }
        Ok(())
    }

    fn assert_archived_import(
        disk: &ServerPlayerData,
        id: Uuid,
        original: &NbtCompound,
    ) -> TestResult {
        assert!(disk.load_data(&id)?.unwrap().get("RootVehicle").is_none());
        let archive = std::fs::read_dir(disk.storage.get_data_path())?
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{id}_vehicle_"))
            })
            .ok_or("missing archived import")?;
        assert_eq!(
            &pumpkin_nbt::nbt_compress::read_gzip_compound_tag(std::fs::File::open(
                archive.path()
            )?)?,
            original
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_logout_failure_survives_destruction_or_unload() -> TestResult {
        for (destroy, before) in [(true, true), (false, true), (true, false), (false, false)] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let id = owner.gameprofile.id;
            let boat = mount_boat(&owner);
            let hull = boat.get_entity();
            let pos = hull.chunk_pos.load();
            let chunk = world.level.get_entity_chunk(pos).await;
            chunk.live.store(true, std::sync::atomic::Ordering::Release);
            owner.remove().await;
            let blocked = disk.storage.get_player_data_path(&id).with_extension("tmp");
            std::fs::create_dir(&blocked)?;
            if !before {
                assert!(disk.handle_player_leave(&owner).is_err());
            }
            if destroy {
                assert!(world.discard_entity(boat.as_ref()));
            } else {
                *world.active_chunks.write().unwrap() = Arc::default();
                world.remove_entities_in_chunks([pos]).await;
                assert!(hull.is_removed());
            }
            if before {
                assert!(disk.handle_player_leave(&owner).is_err());
            }
            assert!(disk.unsettled.contains_key(&id));
            std::fs::remove_dir(blocked)?;
            disk.settle_departure(&server, id).await?;
            assert!(!disk.unsettled.contains_key(&id));
            let (reader, reopened) = vehicle_world(&folder).await?;
            let data = reader
                .player_data_storage
                .load_data(&id)?
                .ok_or("lost first departure")?;
            assert!(data.get("RootVehicle").is_none());
            let chunk = reopened.level.get_entity_chunk(pos).await;
            assert_eq!(
                chunk
                    .data
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|record| record.get_uuid("UUID") == Some(hull.entity_uuid))
                    .count(),
                usize::from(!destroy)
            );
            reopened.level.shutdown().await;
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_publication_records_concurrent_boat_destruction() -> TestResult {
        use crate::entity::RemovalReason;
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let hull = boat.get_entity();
        let pos = hull.chunk_pos.load();
        world.save().await?;
        let capture = world.clone();
        let target = boat.clone();
        *disk.vehicles.during_publish.lock().unwrap() = Some(Box::new(move || {
            assert!(capture.claim_removal(target.as_ref(), RemovalReason::Discarded));
            // Destruction is recorded before unlink waits for the riding lock.
            capture
                .server
                .upgrade()
                .unwrap()
                .player_data_storage
                .record_destruction(&capture, target.get_entity());
        }));
        disk.extract_data_and_save_player(&owner)?;
        assert!(disk.owned.get(&hull.entity_uuid).unwrap().destroyed);
        world.finish_removal(boat.as_ref(), RemovalReason::Discarded);
        disk.extract_data_and_save_player(&owner)?;
        owner.remove().await;
        disk.handle_player_leave(&owner)?;
        let (reader, reopened) = vehicle_world(&folder).await?;
        assert!(
            reader
                .player_data_storage
                .load_data(&owner.gameprofile.id)?
                .unwrap()
                .get("RootVehicle")
                .is_none()
        );
        let chunk = reopened.level.get_entity_chunk(pos).await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .all(|record| record.get_uuid("UUID") != Some(hull.entity_uuid))
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn copied_player_primary_does_not_block_startup_or_restore_twice() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        owner.remove().await;
        disk.handle_player_leave(&owner)?;
        let id = owner.gameprofile.id;
        let copy = Uuid::from_u128(u128::MAX);
        let source = disk.storage.get_player_data_path(&id);
        let bytes = std::fs::read(&source)?;
        std::fs::copy(source, disk.storage.get_player_data_path(&copy))?;
        let (reader, reopened) = vehicle_world(&folder).await?;
        let storage = &reader.player_data_storage;
        let data = storage.load_data(&id)?.unwrap();
        let (rider, _peer) =
            crate::world::vehicle_tests::java_rider_with_uuid(&reader, &reopened, "Owner", id)?;
        rider.read_custom_nbt(&data);
        reopened.hand_back_vehicle(&rider, storage).await?;
        assert!(
            reopened
                .get_entity_by_uuid(boat.get_entity().entity_uuid)
                .is_some()
        );
        assert!(
            storage
                .load_data(&copy)?
                .unwrap()
                .get("RootVehicle")
                .is_none()
        );
        let archive = std::fs::read_dir(storage.storage.get_data_path())?
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().contains("_vehicle_"))
            .ok_or("missing duplicate archive")?;
        assert_eq!(std::fs::read(archive.path())?, bytes);
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejected_first_autosave_preserves_unloaded_cargo() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = loaded_chest_boat(&world);
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        let pos = boat.get_entity().chunk_pos.load();
        let uuid = boat.get_entity().entity_uuid;
        let capture = world.clone();
        let rider = owner.entity_id();
        *disk.vehicles.before_publish.lock().unwrap() = Some(Box::new(move || {
            assert!(boat.get_entity().remove_passenger(rider));
            *capture.active_chunks.write().unwrap() = Arc::default();
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current()
                    .block_on(capture.remove_entities_in_chunks([pos]));
            });
            assert!(capture.get_entity_by_uuid(uuid).is_none());
        }));
        assert!(disk.extract_data_and_save_player(&owner).is_err());
        let chunk = world.level.get_entity_chunk(pos).await;
        let restored = world
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].get_entity().entity_uuid, uuid);
        assert_eq!(
            restored[0]
                .get_container_inventory()
                .unwrap()
                .get_stack(0)
                .item,
            &pumpkin_data::item::Item::DIAMOND
        );
        world.level.shutdown().await;
        Ok(())
    }

    fn loaded_chest_boat(world: &Arc<crate::world::World>) -> Arc<dyn EntityBase> {
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_CHEST_BOAT,
        )));
        boat.get_container_inventory().unwrap().set_stack(
            0,
            pumpkin_data::item_stack::ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND),
        );
        boat
    }

    fn imported_boat(boat: &dyn EntityBase) -> NbtCompound {
        let mut tree = NbtCompound::new();
        boat.write_nbt(&mut tree);
        tree.put_string("id", "minecraft:oak_chest_boat".into());
        let mut root = NbtCompound::new();
        root.put_uuid("Attach", boat.get_entity().entity_uuid);
        root.put_compound("Entity", tree);
        let mut data = NbtCompound::new();
        data.put_compound("RootVehicle", root);
        data
    }

    fn assert_returned_chest_boat(reopened: &crate::world::World, uuid: Uuid) -> TestResult {
        assert_eq!(reopened.entities.load().len(), 1);
        let live = reopened
            .get_entity_by_uuid(uuid)
            .ok_or("missing returned boat")?;
        let cargo = live
            .get_container_inventory()
            .ok_or("missing cargo")?
            .get_stack(0);
        assert_eq!(
            (cargo.item, cargo.item_count),
            (&pumpkin_data::item::Item::DIAMOND, 1)
        );
        Ok(())
    }

    async fn login_imported_rider(
        server: &Arc<crate::server::Server>,
        id: Uuid,
    ) -> Option<Arc<crate::world::World>> {
        use crate::net::{ClientPlatform, GameProfile};
        let profile = GameProfile {
            id,
            name: "ImportRider".into(),
            properties: arc_swap::ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        server
            .add_player(
                Arc::new(ClientPlatform::simulated_player(true)),
                profile,
                None,
            )
            .await
            .map(|(_, world)| world)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_unload_finishes_before_vehicle_login() -> TestResult {
        use crate::plugin::{
            BoxFuture, EventPriority, EventRoHandler,
            api::events::world::world_load::WorldUnloadEvent,
        };
        use crate::server::Server;
        use pumpkin_data::dimension::Dimension;
        use tokio::sync::Notify;

        tokio::task_local! { static CALLER: (); }

        #[derive(Default)]
        struct PauseUnload {
            inherited: std::sync::atomic::AtomicBool,
            entered: Notify,
            resume: Notify,
        }
        impl EventRoHandler<WorldUnloadEvent> for PauseUnload {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                _: &'a WorldUnloadEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    self.inherited.store(
                        CALLER.try_with(|()| ()).is_ok(),
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    self.entered.notify_one();
                    self.resume.notified().await;
                })
            }
        }

        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let create = || server.create_world("other".to_owned(), Dimension::THE_NETHER);
        let target = create();
        let id = Uuid::new_v4();
        let boat = loaded_chest_boat(&target);
        let uuid = boat.get_entity().entity_uuid;
        let mut data = imported_boat(boat.as_ref());
        data.put_string("Dimension", target.dimension.minecraft_name.to_string());
        server
            .player_data_storage
            .storage
            .save_player_data(&id, data)?;
        let pause = Arc::new(PauseUnload::default());
        server
            .plugin_manager
            .register_nonblocking::<WorldUnloadEvent, _>(
                pause.clone(),
                EventPriority::Normal,
                None,
            );
        let mut request = Box::pin(CALLER.scope((), server.unload_world("other")));
        tokio::select! {
            result = &mut request => panic!("unload finished before callback: {result:?}"),
            () = pause.entered.notified() => {}
        }
        drop(request);
        assert!(server.unload_world("other").await.is_err());
        pause.resume.notify_one();
        assert!(pause.inherited.load(std::sync::atomic::Ordering::Relaxed));
        tokio::time::timeout(Duration::from_secs(5), async {
            while server.get_world_by_name("other").is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let reopened = create();
        assert!(!Arc::ptr_eq(&target, &reopened));
        let admitted = login_imported_rider(&server, id)
            .await
            .ok_or("login rejected")?;
        assert!(Arc::ptr_eq(&reopened, &admitted));
        assert_returned_chest_boat(&reopened, uuid)?;
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_import_after_checkpoint_allows_world_unload() -> TestResult {
        use pumpkin_data::dimension::Dimension;

        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let create = || server.create_world("other".to_owned(), Dimension::THE_NETHER);
        let target = create();
        let disk = &server.player_data_storage;
        let id = Uuid::new_v4();
        let boat = loaded_chest_boat(&target);
        let uuid = boat.get_entity().entity_uuid;
        let mut data = imported_boat(boat.as_ref());
        data.put_string("Dimension", target.dimension.minecraft_name.to_string());
        disk.storage.save_player_data(&id, data)?;
        // Complete the first player write so only the handback write fails.
        disk.claim_import(id, &[uuid])?;
        let claimed = disk.load_data(&id)?.ok_or("missing imported boat")?;
        assert!(
            claimed
                .get_compound("RootVehicle")
                .and_then(|root| root.get_compound("Entity"))
                .is_some()
        );
        let blocked = disk.storage.get_player_data_path(&id).with_extension("tmp");
        std::fs::create_dir(&blocked)?;
        assert!(login_imported_rider(&server, id).await.is_none());
        std::fs::remove_dir(blocked)?;
        assert!(
            disk.owned
                .get(&uuid)
                .is_some_and(|slot| !slot.records.is_empty())
        );
        assert!(target.get_entity_by_uuid(uuid).is_none());
        server.unload_world("other").await?;
        assert_eq!(disk.load_data(&id)?, Some(claimed));

        let reopened = create();
        let admitted = login_imported_rider(&server, id)
            .await
            .ok_or("login failed after unload")?;
        assert!(Arc::ptr_eq(&admitted, &reopened));
        assert_returned_chest_boat(&reopened, uuid)?;
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_login_releases_client_and_preserves_embedded_boat() -> TestResult {
        use crate::net::{ClientPlatform, GameProfile, bedrock::BedrockClient};

        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let id = Uuid::new_v4();
        let data = imported_boat(loaded_chest_boat(&world).as_ref());
        disk.storage.save_player_data(&id, data.clone())?;
        let (client, _packets) = BedrockClient::test_outgoing_queue(&server).await?;
        let profile = || GameProfile {
            id,
            name: "CancelledRider".into(),
            properties: arc_swap::ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        let start_login = || {
            let platform = Arc::new(ClientPlatform::Bedrock(client.clone()));
            Box::pin(server.add_player(platform, profile(), None))
        };
        let closing = world.transfers_open.write().await;
        let mut login = start_login();
        assert!(futures::poll!(&mut login).is_pending());
        assert!(client.player.load().is_some());
        assert!(disk.begin_login(id).is_none());
        drop(login);
        assert!(client.player.load().is_none());
        assert!(world.get_player_by_uuid(id).is_none());
        assert!(disk.begin_login(id).is_some());
        assert_eq!(disk.load_data(&id)?, Some(data));
        let (replacement, _peer) = java_rider(&server, &world, "Replacement")?;
        let mut login = start_login();
        assert!(futures::poll!(&mut login).is_pending());
        client.set_player(replacement.clone());
        drop(login);
        assert!(
            client
                .player
                .load()
                .as_ref()
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &replacement))
        );
        client.clear_player();
        drop(closing);
        client.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn login_preserves_embedded_boat_when_listener_unloads_world() -> TestResult {
        check_login_unload(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn persistent_simulated_login_preserves_boat_when_listener_unloads_world() -> TestResult {
        check_login_unload(true).await
    }

    fn unload_on_first_login(server: &crate::server::Server) -> Arc<tokio::sync::Notify> {
        use crate::plugin::{
            BoxFuture, EventPriority, EventRwHandler, player::player_login::PlayerLoginEvent,
        };
        use crate::server::Server;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct UnloadOnce(AtomicBool, Arc<tokio::sync::Notify>);
        impl EventRwHandler<PlayerLoginEvent> for UnloadOnce {
            fn handle<'a>(
                &'a self,
                server: &'a Arc<Server>,
                _: &'a mut PlayerLoginEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if self.0.swap(true, Ordering::Relaxed) {
                        self.1.notify_one();
                    } else {
                        server.unload_world("other").await.unwrap();
                    }
                })
            }
        }

        let entered = Arc::new(tokio::sync::Notify::new());
        server.plugin_manager.register_blocking(
            Arc::new(UnloadOnce(AtomicBool::new(false), entered.clone())),
            EventPriority::Normal,
            None,
        );
        entered
    }

    async fn check_login_unload(simulated: bool) -> TestResult {
        use crate::net::{ClientPlatform, GameProfile};
        use pumpkin_data::dimension::Dimension;
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let create = || server.create_world("other".to_owned(), Dimension::THE_NETHER);
        let target = create();
        let name = "BoatRider";
        let id = Uuid::new_v3(
            &Uuid::NAMESPACE_OID,
            format!("pumpkin:simulated_player:{}", name.to_ascii_lowercase()).as_bytes(),
        );
        let boat = loaded_chest_boat(&target);
        let uuid = boat.get_entity().entity_uuid;
        let mut data = imported_boat(boat.as_ref());
        data.put_string("Dimension", target.dimension.minecraft_name.to_string());
        let disk = &server.player_data_storage;
        disk.storage.save_player_data(&id, data.clone())?;
        let entered = unload_on_first_login(&server);
        let login = async |destination: &Arc<crate::world::World>| {
            if simulated {
                server
                    .spawn_simulated_player_with_persistence(
                        destination,
                        name,
                        CENTER,
                        pumpkin_util::GameMode::Survival,
                        true,
                    )
                    .await
                    .is_ok()
            } else {
                let profile = GameProfile {
                    id,
                    name: name.into(),
                    properties: arc_swap::ArcSwap::from_pointee(vec![]),
                    profile_actions: None,
                };
                server
                    .add_player(
                        Arc::new(ClientPlatform::simulated_player(true)),
                        profile,
                        None,
                    )
                    .await
                    .is_some()
            }
        };
        assert!(!login(&target).await);
        assert!(target.get_player_by_uuid(id).is_none());
        assert!(target.get_entity_by_uuid(uuid).is_none());
        assert_eq!(disk.load_data(&id)?, Some(data.clone()));
        let reopened = create();
        let closing = reopened.transfers_open.write().await;
        let mut retry = std::pin::pin!(login(&reopened));
        tokio::select! {
            result = &mut retry => panic!("login completed during unload: {result}"),
            () = entered.notified() => {}
        }
        assert!(futures::poll!(&mut retry).is_pending());
        assert_eq!(disk.load_data(&id)?, Some(data));
        drop(closing);
        assert!(retry.await);
        assert!(reopened.get_player_by_uuid(id).is_some());
        assert_returned_chest_boat(&reopened, uuid)?;
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn visible_handback_retires_old_cargo_before_release_or_archive() -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_world::chunk::{
            format::pump::PumpFile,
            io::{RegionFile, region_of},
        };
        for reject in [false, true] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let player_id = owner.gameprofile.id;
            let boat = loaded_chest_boat(&world);
            let id = boat.get_entity().entity_uuid;
            let source = boat.get_entity().chunk_pos.load();
            assert!(world.spawn_entity(boat.clone()));
            world.save().await?;
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), owner.clone())
            );
            boat.get_entity().set_pos(CENTER.add_raw(512.0, 0.0, 0.0));
            let target = boat.get_entity().chunk_pos.load();
            boat.get_container_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(2, &Item::EMERALD));
            server
                .player_data_storage
                .extract_data_and_save_player(&owner)?;
            world.level.shutdown().await;
            if reject {
                refused_region(&world, target, None)?;
            }
            // Make the source unreadable after the private save. Neither
            // successful import nor rejection may release ownership yet.
            let source_path = world
                .level
                .level_folder
                .entities_folder
                .join(PumpFile::file_name(region_of(source)));
            let original = std::fs::read(&source_path)?;
            refused_region(&world, source, None)?;
            let (attempt, blocked) = vehicle_world(&folder).await?;
            let storage = &attempt.player_data_storage;
            let private = storage
                .load_data(&player_id)?
                .ok_or("missing private tree")?;
            let (joining, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
                &attempt, &blocked, "Owner", player_id,
            )?;
            joining.read_custom_nbt(&private);
            assert!(blocked.hand_back_vehicle(&joining, storage).await.is_err());
            assert!(blocked.get_entity_by_uuid(id).is_none());
            assert!(storage.has_vehicle_claim(id));
            assert_eq!(storage.load_data(&player_id)?, Some(private));
            assert!(
                !std::fs::read_dir(storage.storage.get_data_path())?
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().contains("_vehicle_"))
            );
            blocked.level.shutdown().await;
            std::fs::write(source_path, original)?;
            let (reader, reopened) = vehicle_world(&folder).await?;
            let disk = &reader.player_data_storage;
            let saved = disk.load_data(&player_id)?.ok_or("missing private tree")?;
            let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
                &reader, &reopened, "Owner", player_id,
            )?;
            rider.read_custom_nbt(&saved);
            reopened.hand_back_vehicle(&rider, disk).await?;
            if reject {
                assert_archived_import(disk, player_id, &saved)?;
            }
            reopened.level.shutdown().await;
            let (_next, after) = vehicle_world(&folder).await?;
            let old = after.level.get_entity_chunk(source).await;
            assert!(after.activate_entity_chunk(&old).unwrap().is_empty());
            if !reject {
                let new = after.level.get_entity_chunk(target).await;
                let restored = after.activate_entity_chunk(&new).unwrap();
                assert_eq!(restored.len(), 1);
                assert_eq!(restored[0].get_entity().entity_uuid, id);
                let stack = restored[0].get_container_inventory().unwrap().get_stack(0);
                assert_eq!((stack.item, stack.item_count), (&Item::EMERALD, 2));
            }
            after.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn visible_handback_failure_preserves_cargo_until_durable_retry() -> TestResult {
        for restart in [None, Some(false), Some(true)] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let id = owner.gameprofile.id;
            let boat = loaded_chest_boat(&world);
            let pos = boat.get_entity().chunk_pos.load();
            let uuid = boat.get_entity().entity_uuid;
            let data = imported_boat(boat.as_ref());
            disk.storage.save_player_data(&id, data.clone())?;
            owner.read_custom_nbt(&data);
            disk.claim_import(id, &[uuid])?;
            let original = disk.load_data(&id)?.unwrap();
            disk.fail_next_vehicle_sync();
            assert!(world.hand_back_vehicle(&owner, disk).await.is_err());
            assert!(world.get_entity_by_uuid(uuid).is_none());
            assert_eq!(disk.load_data(&id)?, Some(original.clone()));
            let chunk = world.level.get_entity_chunk(pos).await;
            assert!(world.activate_entity_chunk(&chunk).unwrap().is_empty());
            world.save().await?;
            world.remove_entities_in_chunks([pos]).await;
            if let Some(rollback) = restart {
                world.level.shutdown().await;
                if rollback {
                    disk.storage.save_player_data(&id, original)?;
                }
                let (reader, reopened) = vehicle_world(&folder).await?;
                let storage = &reader.player_data_storage;
                let chunk = reopened.level.get_entity_chunk(pos).await;
                let _ = reopened.activate_entity_chunk(&chunk).unwrap();
                if rollback {
                    let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
                        &reader, &reopened, "Owner", id,
                    )?;
                    rider.read_custom_nbt(&storage.load_data(&id)?.unwrap());
                    reopened.hand_back_vehicle(&rider, storage).await?;
                }
                assert_returned_chest_boat(&reopened, uuid)?;
                reopened.level.shutdown().await;
            } else {
                owner.read_custom_nbt(&disk.load_data(&id)?.unwrap());
                world.hand_back_vehicle(&owner, disk).await?;
                assert_returned_chest_boat(&world, uuid)?;
                world.level.shutdown().await;
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn visible_handback_rejection_archives_only_once() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let id = owner.gameprofile.id;
        let mut data = imported_boat(loaded_chest_boat(&world).as_ref());
        let Some(pumpkin_nbt::tag::NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle")
        else {
            return Err("Missing imported vehicle".into());
        };
        root.child_tags.remove("Attach");
        root.put_bool("PumpkinOwned", true);
        disk.storage.save_player_data(&id, data)?;
        disk.index_vehicle_owners()?;
        for _ in 0..2 {
            owner.read_custom_nbt(&disk.load_data(&id)?.unwrap());
            disk.fail_next_vehicle_sync();
            assert!(world.hand_back_vehicle(&owner, disk).await.is_err());
        }
        owner.read_custom_nbt(&disk.load_data(&id)?.unwrap());
        world.hand_back_vehicle(&owner, disk).await?;
        assert!(disk.load_data(&id)?.unwrap().get("RootVehicle").is_none());
        assert_eq!(
            std::fs::read_dir(disk.storage.get_data_path())?
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().contains("_vehicle_"))
                .count(),
            1
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_unmarked_handback_fences_the_checkpoint_until_retry() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = loaded_chest_boat(&world);
        let pos = boat.get_entity().chunk_pos.load();
        let data = imported_boat(boat.as_ref());
        let id = owner.gameprofile.id;
        disk.storage.save_player_data(&id, data.clone())?;
        owner.read_custom_nbt(&data);
        let blocked = disk.storage.get_player_data_path(&id).with_extension("tmp");
        std::fs::create_dir(&blocked)?;
        assert!(world.hand_back_vehicle(&owner, disk).await.is_err());
        std::fs::remove_dir(blocked)?;
        let chunk = world.level.get_entity_chunk(pos).await;
        assert!(
            world
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?
                .is_empty()
        );
        world.remove_entities_in_chunks([pos]).await;
        world.hand_back_vehicle(&owner, disk).await?;
        let live = world.entities.load_full();
        assert_eq!(live.len(), 1);
        assert_eq!(
            live[0].get_entity().entity_uuid,
            boat.get_entity().entity_uuid
        );
        assert_eq!(
            live[0].get_container_inventory().unwrap().get_stack(0).item,
            &pumpkin_data::item::Item::DIAMOND
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[expect(
        clippy::too_many_lines,
        reason = "Follow the same imported entity through each ownership state"
    )]
    async fn foreign_dimension_rejects_an_already_restored_import() -> TestResult {
        use pumpkin_data::dimension::Dimension;
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let other = tokio::task::spawn_blocking({
            let server = server.clone();
            move || {
                server.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
            }
        })
        .await??;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_CHEST_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        let id = owner.gameprofile.id;
        owner.remove().await;
        disk.handle_player_leave(&owner)?;
        let mut data = disk.load_data(&id)?.unwrap();
        let (rider, _peer) =
            crate::world::vehicle_tests::java_rider_with_uuid(&server, &world, "Owner", id)?;
        rider.read_custom_nbt(&data);
        world.hand_back_vehicle(&rider, disk).await?;
        let Some(pumpkin_nbt::tag::NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle")
        else {
            panic!("missing graph")
        };
        root.child_tags.remove("PumpkinOwned");
        let uuid = boat.get_entity().entity_uuid;
        let live = world.get_entity_by_uuid(uuid).unwrap();
        let pos = live.get_entity().chunk_pos.load();
        live.get_container_inventory().unwrap().set_stack(
            0,
            pumpkin_data::item_stack::ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND),
        );
        for phase in ["Live", "Dormant", "Destroyed"] {
            if phase == "Dormant" {
                *world.active_chunks.write().unwrap() = Arc::default();
                world.remove_entities_in_chunks([pos]).await;
                assert!(world.get_entity_by_uuid(uuid).is_none());
            } else if phase == "Destroyed" {
                let chunk = world.level.get_entity_chunk(pos).await;
                let restored = world
                    .activate_entity_chunk(&chunk)
                    .ok_or("missing dormant boat")?;
                let [restored] = restored.as_slice() else {
                    return Err("unexpected graph".into());
                };
                assert_eq!(
                    restored
                        .get_container_inventory()
                        .unwrap()
                        .get_stack(0)
                        .item,
                    &pumpkin_data::item::Item::DIAMOND
                );
                assert!(world.discard_entity(restored.as_ref()));
            }
            let (import, _peer) = java_rider(&server, &other, phase)?;
            disk.storage
                .save_player_data(&import.gameprofile.id, data.clone())?;
            import.read_custom_nbt(&data);
            other.hand_back_vehicle(&import, disk).await?;
            assert!(import.embedded_vehicle().is_none());
            assert!(other.get_entity_by_uuid(uuid).is_none());
            assert_archived_import(disk, import.gameprofile.id, &data)?;
        }
        world.save().await?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(pos).await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .all(|record| record.get_uuid("UUID") != Some(uuid))
        );
        reopened.level.shutdown().await;
        let existing = loaded_chest_boat(&world);
        assert!(world.spawn_entity(existing.clone()));
        let source = imported_boat(existing.as_ref());
        for destination in [&world, &other] {
            let (import, _peer) = java_rider(&server, destination, "Unclaimed")?;
            disk.storage
                .save_player_data(&import.gameprofile.id, source.clone())?;
            import.read_custom_nbt(&source);
            destination.hand_back_vehicle(&import, disk).await?;
            assert!(import.embedded_vehicle().is_none());
            assert_archived_import(disk, import.gameprofile.id, &source)?;
            assert!(
                other
                    .get_entity_by_uuid(existing.get_entity().entity_uuid)
                    .is_none()
            );
        }
        other.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_saves_forget_old_unclaimed_mob_locations() -> TestResult {
        use crate::entity::passive::cow::CowEntity;
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let cow = CowEntity::new(Entity::new(world.clone(), CENTER, &EntityType::COW));
        assert!(world.spawn_entity(cow.clone()));
        let entity = cow.get_entity();
        let disk = &server.player_data_storage;
        for i in 0..3 {
            entity.set_pos(CENTER.add_raw(16.0 * f64::from(i), 0.0, 0.0));
            let pos = entity.chunk_pos.load();
            let chunk = world.level.get_entity_chunk(pos).await;
            chunk.live.store(true, std::sync::atomic::Ordering::Release);
            world.save().await?;
            assert_eq!(
                disk.owned.get(&entity.entity_uuid).unwrap().records.len(),
                1
            );
        }
        let source = entity.chunk_pos.load();
        entity.set_pos(CENTER.add_raw(48.0, 0.0, 0.0));
        world.remove_entities_in_chunks([source]).await;
        world
            .remove_entities_in_chunks([entity.chunk_pos.load()])
            .await;
        assert!(!disk.owned.contains_key(&entity.entity_uuid));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn legacy_marker_failure_keeps_the_online_boat_in_world_storage() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let marker = disk.vehicle_marker(&owner.gameprofile.id);
        std::fs::create_dir(&marker)?;
        assert!(disk.load_data(&owner.gameprofile.id)?.is_none());
        let boat = mount_boat(&owner);
        assert!(disk.extract_data_and_save_player(&owner).is_err());
        assert!(owner.persisted_tree.load_full().is_none());
        world.save().await?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened
            .level
            .get_entity_chunk(boat.get_entity().chunk_pos.load())
            .await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .any(|record| record.get_uuid("UUID") == Some(boat.get_entity().entity_uuid))
        );
        std::fs::remove_dir(marker)?;
        disk.extract_data_and_save_player(&owner)?;
        disk.extract_data_and_save_player(&owner)?;
        assert!(owner.persisted_tree.load_full().is_some());
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_unsynced_vehicle_save_preserves_destruction_history() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let hull = boat.get_entity();
        world.save().await?;
        disk.fail_next_vehicle_sync();
        assert!(disk.extract_data_and_save_player(&owner).is_err());
        assert!(
            disk.load_data(&owner.gameprofile.id)?
                .unwrap()
                .get("RootVehicle")
                .is_some()
        );
        assert!(owner.persisted_tree.load_full().is_none());
        assert!(hull.remove_passenger(owner.entity_id()));
        assert!(world.discard_entity(boat.as_ref()));
        disk.extract_data_and_save_player(&owner)?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(hull.chunk_pos.load()).await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .all(|record| record.get_uuid("UUID") != Some(hull.entity_uuid))
        );
        assert!(
            disk.owned
                .get(&hull.entity_uuid)
                .unwrap()
                .records
                .is_empty()
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_graph_cannot_take_an_offline_players_claim() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        owner.remove().await;
        disk.handle_player_leave(&owner)?;
        let mut data = disk.load_data(&owner.gameprofile.id)?.unwrap();
        let Some(pumpkin_nbt::tag::NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle")
        else {
            panic!("missing boat")
        };
        root.child_tags.remove("PumpkinOwned");
        let (reader, reopened) = vehicle_world(&folder).await?;
        let (import, _peer) = java_rider(&reader, &reopened, "Imported")?;
        let storage = &reader.player_data_storage;
        storage
            .storage
            .save_player_data(&import.gameprofile.id, data.clone())?;
        import.read_custom_nbt(&data);
        reopened.hand_back_vehicle(&import, storage).await?;
        assert!(import.embedded_vehicle().is_none());
        assert!(
            reopened
                .get_entity_by_uuid(boat.get_entity().entity_uuid)
                .is_none()
        );
        assert_archived_import(storage, import.gameprofile.id, &data)?;
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn busy_move_holds_the_other_destination_sharing_its_source() -> TestResult {
        let folder = tempdir()?;
        let (_server, world) = vehicle_world(&folder).await?;
        let busy = loaded_chest_boat(&world);
        let second = loaded_chest_boat(&world);
        let id = second.get_entity().entity_uuid;
        let source = second.get_entity().chunk_pos.load();
        let chunk = world.level.get_entity_chunk(source).await;
        assert!(world.activate_entity_chunk(&chunk).is_some());
        assert!(world.spawn_entity(busy.clone()));
        assert!(world.spawn_entity(second.clone()));
        world.save().await?;
        busy.get_entity().set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
        second.get_entity().set_pos(CENTER.add_raw(32.0, 0.0, 0.0));
        let target = second.get_entity().chunk_pos.load();
        save_with_busy_cargo(&world, busy.as_ref()).await;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        for pos in [source, target] {
            let chunk = reopened.level.get_entity_chunk(pos).await;
            assert_eq!(
                chunk
                    .data
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|tag| tag.get_uuid("UUID") == Some(id))
                    .count(),
                usize::from(pos == source)
            );
        }
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_a_transfer_source_requires_a_durable_destination() -> TestResult {
        use crate::{
            entity::Teleported, plugin::api::events::player::player_teleport::TeleportCause,
        };
        use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let other = tokio::task::spawn_blocking({
            let server = server.clone();
            move || {
                server.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
            }
        })
        .await??;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &other, "Owner")?;
        let boat = loaded_chest_boat(&other);
        let id = boat.get_entity().entity_uuid;
        let pos = boat.get_entity().chunk_pos.load();
        let data = imported_boat(boat.as_ref());
        disk.storage
            .save_player_data(&owner.gameprofile.id, data.clone())?;
        owner.read_custom_nbt(&data);
        other.hand_back_vehicle(&owner, disk).await?;
        let live = other.get_entity_by_uuid(id).ok_or("missing source")?;
        let Some(Teleported::ToWorld(away)) = live.get_entity().teleport_and_return(
            CENTER,
            None,
            None,
            &world,
            TeleportCause::Unknown,
        ) else {
            return Err("missing transfer".into());
        };
        owner.remove().await;
        let inventory = away.get_container_inventory().ok_or("missing chest")?;
        inventory.set_stack(0, ItemStack::new(2, &Item::EMERALD));
        let mut close = std::pin::pin!(server.unload_world("other"));
        let result = std::future::poll_fn(|cx| {
            let mut result = std::task::Poll::Pending;
            assert!(inventory.update_stack(0, &mut |_| {
                result = close.as_mut().poll(cx);
                true
            }));
            result
        })
        .await;
        assert!(result.is_err());
        let source = other.level.get_entity_chunk(pos).await;
        assert!(
            source
                .data
                .lock()
                .unwrap()
                .iter()
                .any(|tag| tag.get_uuid("UUID") == Some(id))
        );
        drop(inventory);
        server.unload_world("other").await?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(pos).await;
        let restored = reopened
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].get_entity().entity_uuid, id);
        let cargo = restored[0].get_container_inventory().unwrap().get_stack(0);
        assert_eq!(cargo.item, &Item::EMERALD);
        assert_eq!(cargo.item_count, 2);
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unloading_a_previous_dimension_releases_only_stale_vehicle_records() -> TestResult {
        check_previous_dimension_unload(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mounted_logout_retires_the_unloaded_dimension_before_relogin() -> TestResult {
        check_previous_dimension_unload(true).await
    }

    async fn mount_boat_after_dimension_round_trip(
        owner: &Arc<Player>,
        other: &Arc<crate::world::World>,
        disk: &ServerPlayerData,
    ) -> TestResult<(Arc<dyn EntityBase>, super::ChunkLocation)> {
        use crate::{
            entity::Teleported, plugin::api::events::player::player_teleport::TeleportCause,
        };
        let world = owner.world();
        let boat = loaded_chest_boat(&world);
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        let id = boat.get_entity().entity_uuid;
        disk.extract_data_and_save_player(owner)?;
        assert!(boat.get_entity().remove_passenger(owner.entity_id()));
        let Some(Teleported::ToWorld(away)) = boat.get_entity().teleport_and_return(
            CENTER,
            None,
            None,
            other,
            TeleportCause::Unknown,
        ) else {
            return Err("missing transferred boat".into());
        };
        other.save().await?;
        let Some(Teleported::ToWorld(back)) = away.get_entity().teleport_and_return(
            CENTER,
            None,
            None,
            &world,
            TeleportCause::Unknown,
        ) else {
            return Err("boat did not return".into());
        };
        assert!(
            back.get_entity()
                .add_passenger_forced(back.clone(), owner.clone())
        );
        disk.extract_data_and_save_player(owner)?;
        assert!(
            disk.owned
                .get(&id)
                .unwrap()
                .records
                .iter()
                .any(|(path, _)| *path == other.level.level_folder.dim_folder)
        );
        let source = (
            other.level.level_folder.dim_folder.clone(),
            away.get_entity().chunk_pos.load(),
        );
        assert_eq!(back.get_entity().entity_uuid, id);
        Ok((back, source))
    }

    async fn check_previous_dimension_unload(logout: bool) -> TestResult {
        use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let other = tokio::task::spawn_blocking({
            let server = server.clone();
            move || {
                server.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
            }
        })
        .await??;
        activate_origin_chunk(&world);
        activate_origin_chunk(&other);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let (back, source) = mount_boat_after_dimension_round_trip(&owner, &other, disk).await?;
        let id = back.get_entity().entity_uuid;
        if logout {
            owner.remove().await;
            disk.handle_player_leave(&owner)?;
            assert!(
                disk.owned
                    .get(&id)
                    .is_some_and(|slot| slot.stored_with_player)
            );
        }
        let sources = || disk.handback_sources(owner.gameprofile.id, &[id], None);
        assert!(sources()?.contains_key(&source));
        if !logout {
            let mut snapshot = disk.load_data(&owner.gameprofile.id)?.unwrap();
            let publication =
                ServerPlayerData::prepare_publication(&world, &disk.vehicles, &mut snapshot)?
                    .ok_or("missing private tree")?;
            let error = other
                .prune_vehicle_records(source.1, &[id])
                .await
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
            assert!(sources()?.contains_key(&source));
            drop(publication);
        }
        server.unload_world("other").await?;
        assert!(!sources()?.contains_key(&source));
        assert!(
            disk.owned
                .get(&id)
                .unwrap()
                .records
                .iter()
                .all(|(path, _)| *path != other.level.level_folder.dim_folder)
        );
        if logout {
            world.level.shutdown().await;
            let (reader, reopened) = vehicle_world(&folder).await?;
            assert!(reader.get_world_by_name("other").is_none());
            let admitted = login_imported_rider(&reader, owner.gameprofile.id)
                .await
                .ok_or("login rejected after source unload")?;
            assert!(Arc::ptr_eq(&admitted, &reopened));
            assert_returned_chest_boat(&reopened, id)?;
            reopened.level.shutdown().await;
            return Ok(());
        }
        assert!(back.get_entity().remove_passenger(owner.entity_id()));
        owner
            .inventory()
            .set_held_item(ItemStack::new(1, &Item::DIAMOND));
        disk.extract_data_and_save_player(&owner)?;
        owner.remove().await;
        disk.handle_player_leave(&owner)?;
        let saved = disk.load_data(&owner.gameprofile.id)?.unwrap();
        assert_eq!(saved.get_list("Inventory").unwrap().len(), 1);
        assert!(saved.get("RootVehicle").is_none());
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened
            .level
            .get_entity_chunk(back.get_entity().chunk_pos.load())
            .await;
        assert_eq!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .filter(|record| record.get_uuid("UUID") == Some(id))
                .count(),
            1
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    fn oversize_vehicle(data: &mut NbtCompound) {
        use pumpkin_nbt::tag::NbtTag;

        let Some(NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle") else {
            panic!("missing mount")
        };
        let Some(NbtTag::Compound(tree)) = root.child_tags.get_mut("Entity") else {
            panic!("missing tree")
        };
        tree.put(
            "Padding",
            NbtTag::ByteArray(
                vec![0; pumpkin_nbt::nbt_compress::MAX_COMPOUND_BYTES as usize].into(),
            ),
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_first_fallback_retries_on_foot() -> TestResult {
        for legacy in [false, true] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let id = owner.gameprofile.id;
            let marker = disk.vehicle_marker(&id);
            if legacy {
                std::fs::create_dir(&marker)?;
                assert!(disk.load_data(&id)?.is_none());
            }
            let boat = mount_boat(&owner);
            let hull = boat.get_entity();
            let origin = hull.chunk_pos.load();
            let mut data = NbtCompound::new();
            NBTStorage::write_nbt(owner.as_ref(), &mut data);
            if !legacy {
                oversize_vehicle(&mut data);
            }
            world
                .fail_checkpoint_after_write
                .store(true, std::sync::atomic::Ordering::Release);
            assert!(
                ServerPlayerData::write_snapshot(
                    &owner,
                    disk.storage.begin_save(id).unwrap(),
                    data,
                    &disk.vehicles,
                    false
                )
                .is_err()
            );
            assert!(
                !world
                    .fail_checkpoint_after_write
                    .load(std::sync::atomic::Ordering::Acquire)
            );
            assert!(hull.remove_passenger(owner.entity_id()));
            if legacy {
                std::fs::remove_dir(marker)?;
                hull.set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
            } else {
                assert!(world.discard_entity(boat.as_ref()));
            }
            disk.extract_data_and_save_player(&owner)?;
            let (_reader, reopened) = vehicle_world(&folder).await?;
            let present = |chunk: &[_]| {
                chunk
                    .iter()
                    .any(|tag: &NbtCompound| tag.get_uuid("UUID") == Some(hull.entity_uuid))
            };
            let old = reopened.level.get_entity_chunk(origin).await;
            assert!(!present(&old.data.lock().unwrap()));
            if legacy {
                let moved = reopened.level.get_entity_chunk(hull.chunk_pos.load()).await;
                assert!(present(&moved.data.lock().unwrap()));
            }
            reopened.level.shutdown().await;
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn oversized_vehicle_falls_back_only_when_player_data_fits() -> TestResult {
        use pumpkin_nbt::tag::NbtTag;
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let id = owner.gameprofile.id;
        let bytes = || {
            NbtTag::ByteArray(
                vec![0; pumpkin_nbt::nbt_compress::MAX_COMPOUND_BYTES as usize].into(),
            )
        };
        let mut data = NbtCompound::new();
        NBTStorage::write_nbt(owner.as_ref(), &mut data);
        let Some(NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle") else {
            panic!("missing mount")
        };
        let Some(NbtTag::Compound(tree)) = root.child_tags.get_mut("Entity") else {
            panic!("missing tree")
        };
        tree.put("Padding", bytes());
        data.put_int("Score", 42);
        assert!(ServerPlayerData::write_snapshot(
            &owner,
            disk.storage.begin_save(id).unwrap(),
            data,
            &disk.vehicles,
            false
        )?);
        let saved = disk.load_data(&id)?.unwrap();
        assert_eq!(saved.get_int("Score"), Some(42));
        assert!(saved.get("RootVehicle").is_none());
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened
            .level
            .get_entity_chunk(boat.get_entity().chunk_pos.load())
            .await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .any(|tag| tag.get_uuid("UUID") == Some(boat.get_entity().entity_uuid))
        );
        let mut large = NbtCompound::new();
        large.put("Padding", bytes());
        assert!(matches!(
            ServerPlayerData::write_snapshot(
                &owner,
                disk.storage.begin_save(id).unwrap(),
                large,
                &disk.vehicles,
                false
            ),
            Err(PlayerDataError::TooLarge)
        ));
        assert_eq!(disk.load_data(&id)?.as_ref(), Some(&saved));
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn visible_but_unsynced_vehicle_blocks_a_second_owner() {
        let writes = super::VehicleWrites::default();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let boat = Uuid::new_v4();
        assert!(
            writes
                .publish(first, &[boat], &mut || Ok(Err(std::io::Error::other(
                    "directory sync"
                ))))
                .is_err()
        );
        assert!(writes.publish(second, &[boat], &mut || Ok(Ok(()))).is_err());
        writes.publish(first, &[], &mut || Ok(Ok(()))).unwrap();
        writes.publish(second, &[boat], &mut || Ok(Ok(()))).unwrap();
    }

    #[test]
    fn removing_an_old_parent_promotes_only_unclaimed_passengers() {
        use pumpkin_nbt::tag::NbtTag;
        let mut boat = NbtCompound::new();
        let parent = Uuid::new_v4();
        boat.put_uuid("UUID", parent);
        boat.put_list(
            "Pos",
            vec![
                NbtTag::Double(8.5),
                NbtTag::Double(64.0),
                NbtTag::Double(8.5),
            ],
        );
        let mut child = NbtCompound::new();
        child.put_uuid("UUID", Uuid::new_v4());
        child.put_string("id", "minecraft:villager".into());
        let mut claimed = child.clone();
        let passenger = Uuid::new_v4();
        claimed.put_uuid("UUID", passenger);
        boat.put_list(
            "Passengers",
            vec![NbtTag::Compound(child.clone()), NbtTag::Compound(claimed)],
        );
        let mut unrelated = NbtCompound::new();
        unrelated.put_uuid("UUID", Uuid::new_v4());
        unrelated.put("Pos", boat.get("Pos").unwrap().clone());
        let mut unknown = NbtCompound::new();
        unknown.put_string("id", "example:unknown".into());
        unknown.put_uuid("UUID", Uuid::new_v4());
        unrelated.put_list("Passengers", vec![NbtTag::Compound(unknown.clone())]);
        let mut records = vec![boat.clone(), unrelated.clone()];
        super::filter_vehicle_records(&mut records, |id| id != parent && id != passenger);
        assert_eq!(records[0], unrelated);

        // A removed intermediate passenger can inherit the root's position
        // without changing the saved children of the promoted subtree.
        let mut middle = NbtCompound::new();
        middle.put_uuid("UUID", passenger);
        let mut promoted = child.clone();
        promoted.put_list("Passengers", vec![NbtTag::Compound(unknown)]);
        middle.put_list("Passengers", vec![NbtTag::Compound(promoted.clone())]);
        let mut outer = boat.clone();
        outer.put_list("Passengers", vec![NbtTag::Compound(middle)]);
        let mut records = vec![outer];
        super::filter_vehicle_records(&mut records, |id| id != parent && id != passenger);
        promoted.put("Pos", boat.get("Pos").unwrap().clone());
        assert_eq!(records, [promoted]);

        for duplicate in [false, true] {
            let mut records = vec![boat.clone()];
            if duplicate {
                records.push(child.clone());
            }
            super::filter_vehicle_records(&mut records, |id| id != parent && id != passenger);
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].get_uuid("UUID"), child.get_uuid("UUID"));
            if !duplicate {
                assert_eq!(records[0].get("Pos"), boat.get("Pos"));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn duplicate_passenger_ids_archive_the_import_without_reserving_entities() -> TestResult {
        use pumpkin_nbt::tag::NbtTag;
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = Uuid::new_v4();
        let passenger = Uuid::new_v4();
        let mut child = NbtCompound::new();
        child.put_uuid("UUID", passenger);
        child.put_string("id", "minecraft:pig".into());
        let mut tree = NbtCompound::new();
        tree.put_uuid("UUID", boat);
        tree.put_string("id", "minecraft:oak_boat".into());
        tree.put_list(
            "Passengers",
            vec![NbtTag::Compound(child.clone()), NbtTag::Compound(child)],
        );
        let mut root = NbtCompound::new();
        root.put_uuid("Attach", boat);
        root.put_compound("Entity", tree);
        let mut data = NbtCompound::new();
        data.put_compound("RootVehicle", root);
        disk.storage
            .save_player_data(&owner.gameprofile.id, data.clone())?;
        owner.read_custom_nbt(&data);
        world.hand_back_vehicle(&owner, disk).await?;
        assert!(owner.embedded_vehicle().is_none());
        assert_archived_import(disk, owner.gameprofile.id, &data)?;
        for uuid in [boat, passenger] {
            assert!(world.get_entity_by_uuid(uuid).is_none());
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn activation_during_checkpoint_keeps_claimed_cargo_on_disk() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let boat = loaded_chest_boat(&world);
        let id = boat.get_entity().entity_uuid;
        let pos = boat.get_entity().chunk_pos.load();
        assert!(world.spawn_entity(boat.clone()));
        server
            .player_data_storage
            .track_departing_node(boat.get_entity());
        world.activate_before_entity_sync(pos).await?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(pos).await;
        let restored = reopened
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].get_entity().entity_uuid, id);
        assert_eq!(
            restored[0]
                .get_container_inventory()
                .unwrap()
                .get_stack(0)
                .item,
            &pumpkin_data::item::Item::DIAMOND
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    fn refused_region(
        world: &crate::world::World,
        destination: pumpkin_util::math::vector2::Vector2<i32>,
        version: Option<i32>,
    ) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        let mut tag = NbtCompound::new();
        if let Some(version) = version {
            tag.put_int("DataVersion", version);
        }
        seed_entity_chunk(world, destination, tag)
    }

    fn seed_entity_chunk(
        world: &crate::world::World,
        destination: pumpkin_util::math::vector2::Vector2<i32>,
        tag: NbtCompound,
    ) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        use pumpkin_world::chunk::{
            format::pump::PumpFile,
            io::{RegionFile, region_chunk_index, region_of},
        };
        let region = region_of(destination);
        let path = world
            .level
            .level_folder
            .entities_folder
            .join(PumpFile::file_name(region));
        let mut file = PumpFile::open(&path, region)?;
        file.stage_chunk(
            region_chunk_index(destination),
            PumpFile::encode_chunk(pumpkin_nbt::Nbt::new(String::new(), tag).write(), &())?,
        );
        file.flush(true)?;
        drop(file);
        Ok(path)
    }

    async fn check_malformed_entity_collection(entities: pumpkin_nbt::tag::NbtTag) -> TestResult {
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::{format::pump::PumpFile, io::RegionFile};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = loaded_chest_boat(&world);
        let pos = boat.get_entity().chunk_pos.load();
        assert_eq!(pos, Vector2::new(0, 0));
        let mut tag = NbtCompound::new();
        tag.put_int("DataVersion", pumpkin_data::game_version::WORLD_VERSION);
        tag.put("Position", NbtTag::IntArray(vec![0, 0]));
        tag.put("Entities", entities);
        let path = seed_entity_chunk(&world, pos, tag)?;
        let before = std::fs::read(&path)?;
        let original = PumpFile::open(&path, pos)?
            .read_chunk(0)?
            .ok_or("missing fixture")?;
        let mut data = imported_boat(boat.as_ref());
        let Some(NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle") else {
            return Err("missing vehicle".into());
        };
        root.put_bool("PumpkinOwned", true);
        disk.storage
            .save_player_data(&owner.gameprofile.id, data.clone())?;
        owner.read_custom_nbt(&data);
        world.hand_back_vehicle(&owner, disk).await?;
        assert_archived_import(disk, owner.gameprofile.id, &data)?;
        assert_eq!(std::fs::read(&path)?, before);
        let neighbor = Vector2::new(1, 0);
        world.level.checkpoint_vehicle(neighbor, |_| {}).await?;
        world.level.shutdown().await;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        assert!(reopened.level.load_entity_chunk(pos).await.is_none());
        let empty = reopened
            .level
            .load_entity_chunk(neighbor)
            .await
            .ok_or("empty list refused")?;
        assert!(empty.data.lock().unwrap().is_empty());
        let file = PumpFile::open(&path, pos)?;
        assert!(file.has_chunk(1));
        assert_eq!(file.read_chunk(0)?, Some(original));
        reopened.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn handback_preserves_a_compound_in_place_of_the_entity_list() -> TestResult {
        use pumpkin_nbt::tag::NbtTag;
        let mut cargo = NbtCompound::new();
        cargo.put_string("id", "minecraft:diamond".into());
        cargo.put_int("count", 1);
        cargo.put_byte("Slot", 0);
        let mut boat = NbtCompound::new();
        boat.put_string("id", "minecraft:oak_chest_boat".into());
        boat.put_list("Items", vec![NbtTag::Compound(cargo)]);
        check_malformed_entity_collection(NbtTag::Compound(boat)).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn handback_preserves_an_entity_list_with_invalid_elements() -> TestResult {
        use pumpkin_nbt::tag::NbtTag;
        check_malformed_entity_collection(NbtTag::List(vec![NbtTag::Int(7)])).await
    }

    async fn check_damaged_vehicle_region(
        format: pumpkin_config::chunk::ChunkConfig,
        filename: &str,
        damage: std::ops::Range<usize>,
    ) -> TestResult {
        use crate::world::vehicle_tests::vehicle_world_with_storage;
        use pumpkin_util::math::vector2::Vector2;
        let folder = tempdir()?;
        let (_server, initial) = vehicle_world_with_storage(&folder, 0, format.clone()).await?;
        let pos = Vector2::new(0, 0);
        let other = Vector2::new(31, 31);
        let mut original = NbtCompound::new();
        original.put_string("id", "example:preserved".into());
        initial
            .level
            .checkpoint_vehicle(pos, |records| records.push(original.clone()))
            .await?;
        initial.level.shutdown().await;
        let path = initial.level.level_folder.entities_folder.join(filename);
        let mut bytes = std::fs::read(&path)?;
        let damage = if damage.is_empty() {
            // Turn the existing Anvil record into a stub with no external .mcc.
            let sector = u32::from_be_bytes(bytes[..4].try_into()?) >> 8;
            let marker = sector as usize * 4096 + 4;
            marker..marker + 1
        } else {
            damage
        };
        let intact = bytes[damage.clone()].to_vec();
        assert!(intact.iter().any(|byte| *byte != 0));
        if damage.start >= 4096 {
            bytes[damage.start] |= 0x80;
        } else {
            bytes[damage.clone()].fill(0);
        }
        std::fs::write(&path, &bytes)?;
        let (server, world) = vehicle_world_with_storage(&folder, 0, format.clone()).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = loaded_chest_boat(&world);
        let mut data = imported_boat(boat.as_ref());
        let Some(pumpkin_nbt::tag::NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle")
        else {
            return Err("missing vehicle".into());
        };
        root.put_bool("PumpkinOwned", true);
        disk.storage
            .save_player_data(&owner.gameprofile.id, data.clone())?;
        owner.read_custom_nbt(&data);
        world.hand_back_vehicle(&owner, disk).await?;
        assert_archived_import(disk, owner.gameprofile.id, &data)?;
        assert_eq!(std::fs::read(&path)?, bytes);
        let mut refused = rustc_hash::FxHashSet::default();
        let destinations = world
            .level
            .prepare_entity_chunks(vec![pos, other], &mut refused)
            .await;
        assert!(refused.contains(&pos));
        assert!(destinations.chunk(&pos).is_none());
        let healthy = destinations.chunk(&other).ok_or("healthy chunk refused")?;
        drop(destinations);
        let mut neighbor = NbtCompound::new();
        neighbor.put_string("id", "example:neighbor".into());
        healthy.data.lock().unwrap().push(neighbor.clone());
        pumpkin_world::chunk::io::Dirtiable::mark_dirty(&*healthy, true);
        world.level.sync_entity_chunks(&[other]).await?;
        world.level.shutdown().await;
        let mut written = std::fs::read(&path)?;
        assert_eq!(written[damage.clone()], bytes[damage.clone()]);
        written[damage].copy_from_slice(&intact);
        std::fs::write(&path, written)?;
        let (_reader, reopened) = vehicle_world_with_storage(&folder, 0, format).await?;
        for (at, expected) in [(pos, original), (other, neighbor)] {
            let chunk = reopened
                .level
                .load_entity_chunk(at)
                .await
                .ok_or("unreadable after repair")?;
            assert_eq!(*chunk.data.lock().unwrap(), vec![expected]);
        }
        reopened.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn damaged_vehicle_region_linear_checksum() -> TestResult {
        // Superblock, bitmap, empty features, compressed size and level precede the hash.
        let hash = 26 + 128 + 1 + 5;
        check_damaged_vehicle_region(
            pumpkin_config::chunk::ChunkConfig::Linear,
            "r.0.0.linear",
            hash..hash + 8,
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn damaged_vehicle_region_pump_length() -> TestResult {
        // The first sector is followed by offset and byte length.
        check_damaged_vehicle_region(
            pumpkin_config::chunk::ChunkConfig::Pump,
            "r.0.0.pump",
            260..264,
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn damaged_vehicle_region_anvil_sector_count() -> TestResult {
        check_damaged_vehicle_region(
            pumpkin_config::chunk::ChunkConfig::Anvil(
                pumpkin_config::chunk::AnvilChunkConfig::default(),
            ),
            "r.0.0.mca",
            3..4,
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn damaged_vehicle_region_anvil_missing_external_file() -> TestResult {
        check_damaged_vehicle_region(
            pumpkin_config::chunk::ChunkConfig::Anvil(
                pumpkin_config::chunk::AnvilChunkConfig::default(),
            ),
            "r.0.0.mca",
            0..0,
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refused_cart_after_source_unload() -> TestResult {
        check_refused_source(RefusedMove::Unload).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refused_boat_returning_before_publication() -> TestResult {
        check_refused_source(RefusedMove::Return).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refused_cart_in_another_dimension() -> TestResult {
        check_refused_source(RefusedMove::Nether).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn healthy_cart_unloads_only_at_its_destination() -> TestResult {
        check_healthy_cart_unload(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn healthy_cart_destroyed_after_source_unload_stays_removed() -> TestResult {
        check_healthy_cart_unload(true).await
    }

    async fn check_healthy_cart_unload(destroy: bool) -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (_server, initial) = vehicle_world(&folder).await?;
        let cart = transfer_vehicle(&initial, &RefusedMove::Unload);
        let source = cart.get_entity().chunk_pos.load();
        let id = cart.get_entity().entity_uuid;
        assert!(initial.spawn_entity(cart));
        initial.save().await?;
        initial.level.shutdown().await;
        let (_server, world) = vehicle_world(&folder).await?;
        let chunk = world.level.get_entity_chunk(source).await;
        world
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let cart = world.get_entity_by_uuid(id).ok_or("missing cart")?;
        cart.get_entity().set_pos(CENTER.add_raw(32.0, 0.0, 0.0));
        let target = cart.get_entity().chunk_pos.load();
        world.remove_entities_in_chunks([source]).await;
        assert!(!chunk.live.load(std::sync::atomic::Ordering::Acquire));
        world
            .level
            .sync_entity_chunks(&[source])
            .await
            .map_err(|error| error.to_string())?;
        if destroy {
            world.remove_entity(cart.as_ref());
        } else {
            cart.get_container_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(2, &Item::EMERALD));
            world.remove_entities_in_chunks([target]).await;
            world
                .level
                .sync_entity_chunks(&[target])
                .await
                .map_err(|error| error.to_string())?;
        }
        assert!(world.get_entity_by_uuid(id).is_none());
        // Read the two synchronized chunks without a full save or shutdown cleanup.
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let previous = reopened.level.get_entity_chunk(source).await;
        assert!(previous.data.lock().unwrap().is_empty());
        let next = reopened.level.get_entity_chunk(target).await;
        assert_eq!(next.data.lock().unwrap().len(), usize::from(!destroy));
        if !destroy {
            reopened
                .activate_entity_chunk(&next)
                .ok_or("already active")?;
            let saved = reopened
                .get_entity_by_uuid(id)
                .ok_or("missing moved cart")?;
            let cargo = saved.get_container_inventory().unwrap().get_stack(0);
            assert_eq!((cargo.item, cargo.item_count), (&Item::EMERALD, 2));
        }
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn busy_cart_rejects_both_ends_of_joint_unload() -> TestResult {
        let folder = tempdir()?;
        let (_server, initial) = vehicle_world(&folder).await?;
        let cart = transfer_vehicle(&initial, &RefusedMove::Unload);
        let source = cart.get_entity().chunk_pos.load();
        let id = cart.get_entity().entity_uuid;
        assert!(initial.spawn_entity(cart));
        initial.save().await?;
        initial.level.shutdown().await;
        let (_server, world) = vehicle_world(&folder).await?;
        let chunk = world.level.get_entity_chunk(source).await;
        world
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let cart = world.get_entity_by_uuid(id).ok_or("missing cart")?;
        cart.get_entity().set_pos(CENTER.add_raw(32.0, 0.0, 0.0));
        let target = cart.get_entity().chunk_pos.load();
        let handle = cart.get_container_inventory().unwrap();
        world.remove_entities_in_chunks([source, target]).await;
        assert!(world.get_entity_by_uuid(id).is_some());
        world
            .level
            .sync_entity_chunks(&[source, target])
            .await
            .map_err(|error| error.to_string())?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let previous = reopened.level.get_entity_chunk(source).await;
        reopened
            .activate_entity_chunk(&previous)
            .ok_or("already active")?;
        let saved = reopened.get_entity_by_uuid(id).ok_or("lost busy cart")?;
        let stack = saved.get_container_inventory().unwrap().get_stack(0);
        assert_eq!(
            (stack.item, stack.item_count),
            (&pumpkin_data::item::Item::DIAMOND, 1)
        );
        drop(handle);
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn healthy_cart_saves_destination_first() -> TestResult {
        check_dimension_cart(true, CartAdmission::Free).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn healthy_cart_saves_source_first() -> TestResult {
        check_dimension_cart(false, CartAdmission::Free).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pending_cart_dimension_transfer_keeps_original_until_retry() -> TestResult {
        check_dimension_cart(false, CartAdmission::Reserved).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cart_portal_transfer_with_open_inventory() -> TestResult {
        check_dimension_cart(false, CartAdmission::Menu).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cart_portal_transfer_retries_busy_inventory() -> TestResult {
        check_dimension_cart(false, CartAdmission::PortalEdit).await
    }

    enum CartAdmission {
        Free,
        Editing,
        Reserved,
        Menu,
        PortalEdit,
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn busy_cart_dimension_transfer_retries_after_edit() -> TestResult {
        check_dimension_cart(false, CartAdmission::Editing).await
    }

    fn admit_cart(
        other: &Arc<crate::world::World>,
        world: &Arc<crate::world::World>,
        cart: &Arc<dyn EntityBase>,
        admission: &CartAdmission,
    ) -> TestResult<Arc<dyn EntityBase>> {
        use crate::{
            entity::Teleported, plugin::api::events::player::player_teleport::TeleportCause,
        };
        use pumpkin_data::item::Item;
        let id = cart.get_entity().entity_uuid;
        let transfer = || {
            cart.get_entity()
                .teleport_and_return(CENTER, None, None, world, TeleportCause::Unknown)
        };
        if matches!(admission, CartAdmission::Reserved) {
            crate::world::vehicle_tests::with_reserved_uuid(world, id, || {
                assert!(transfer().is_none());
                assert!(other.get_entity_by_uuid(id).is_some());
                assert!(world.get_entity_by_uuid(id).is_none());
                let stack = cart.get_container_inventory().unwrap().get_stack(0);
                assert_eq!((stack.item, stack.item_count), (&Item::DIAMOND, 1));
            });
        }
        if matches!(admission, CartAdmission::Editing) {
            let handle = cart.get_container_inventory().unwrap();
            assert!(handle.update_stack(0, &mut |stack| {
                assert!(transfer().is_none());
                assert_eq!(stack.item, &Item::DIAMOND);
                true
            }));
            assert!(other.get_entity_by_uuid(id).is_some());
            assert!(world.get_entity_by_uuid(id).is_none());
        }
        let moved = if matches!(admission, CartAdmission::Menu | CartAdmission::PortalEdit) {
            crate::world::vehicle_tests::transfer_cart_through_portal(
                other,
                world,
                cart,
                matches!(admission, CartAdmission::PortalEdit),
            )?;
            world.get_entity_by_uuid(id).ok_or("missing portal cart")?
        } else {
            let Some(Teleported::ToWorld(moved)) = transfer() else {
                return Err("missing transfer".into());
            };
            moved
        };
        Ok(moved)
    }

    async fn check_dimension_cart(destination_first: bool, admission: CartAdmission) -> TestResult {
        use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
        async fn nether(
            server: Arc<crate::server::Server>,
        ) -> TestResult<Arc<crate::world::World>> {
            Ok(tokio::task::spawn_blocking(move || {
                server.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
            })
            .await??)
        }
        let folder = tempdir()?;
        let (owner, initial) = vehicle_world(&folder).await?;
        let start = nether(owner.clone()).await?;
        let cart = transfer_vehicle(&start, &RefusedMove::Unload);
        let source = cart.get_entity().chunk_pos.load();
        let id = cart.get_entity().entity_uuid;
        assert!(start.spawn_entity(cart));
        start.save().await?;
        start.level.shutdown().await;
        initial.level.shutdown().await;
        let (server, world) = vehicle_world(&folder).await?;
        let other = nether(server.clone()).await?;
        let chunk = other.level.get_entity_chunk(source).await;
        other
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let cart = other.get_entity_by_uuid(id).ok_or("missing source cart")?;
        let moved = admit_cart(&other, &world, &cart, &admission)?;
        let inventory = moved.get_container_inventory().unwrap();
        assert_eq!(inventory.get_stack(0).item, &Item::DIAMOND);
        inventory.set_stack(0, ItemStack::new(2, &Item::EMERALD));
        drop(inventory);
        if destination_first {
            world.save().await?;
            other.save().await?;
        } else {
            other.save().await?;
            world.save().await?;
        }
        let (reader, reopened) = vehicle_world(&folder).await?;
        let origin = nether(reader.clone()).await?;
        assert!(
            origin
                .level
                .get_entity_chunk(source)
                .await
                .data
                .lock()
                .unwrap()
                .is_empty()
        );
        let next = reopened.level.get_entity_chunk(source).await;
        assert_eq!(next.data.lock().unwrap().len(), 1);
        reopened
            .activate_entity_chunk(&next)
            .ok_or("already active")?;
        let saved = reopened
            .get_entity_by_uuid(id)
            .ok_or("missing moved cart")?;
        let cargo = saved.get_container_inventory().unwrap().get_stack(0);
        assert_eq!((cargo.item, cargo.item_count), (&Item::EMERALD, 2));
        origin.level.shutdown().await;
        reopened.level.shutdown().await;
        other.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    enum RefusedMove {
        Unload,
        Return,
        Nether,
    }

    fn transfer_vehicle(
        initial: &Arc<crate::world::World>,
        case: &RefusedMove,
    ) -> Arc<dyn EntityBase> {
        use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        if matches!(case, RefusedMove::Return) {
            loaded_chest_boat(initial)
        } else {
            let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::new(
                initial.clone(),
                CENTER,
                MinecartType::Chest,
            ));
            cart.get_container_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(1, &Item::DIAMOND));
            cart
        }
    }

    async fn check_refused_source(case: RefusedMove) -> TestResult {
        use crate::{
            entity::Teleported, plugin::api::events::player::player_teleport::TeleportCause,
        };
        use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (_server, initial) = vehicle_world(&folder).await?;
        let vehicle = transfer_vehicle(&initial, &case);
        let neighbor = loaded_chest_boat(&initial);
        let neighbor_id = neighbor.get_entity().entity_uuid;
        assert!(initial.spawn_entity(neighbor));
        let source = vehicle.get_entity().chunk_pos.load();
        let id = vehicle.get_entity().entity_uuid;
        assert!(initial.spawn_entity(vehicle));
        initial.save().await?;
        initial.level.shutdown().await;
        let (server, world) = vehicle_world(&folder).await?;
        let chunk = world.level.get_entity_chunk(source).await;
        world
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let vehicle = world.get_entity_by_uuid(id).ok_or("missing vehicle")?;
        let neighbor = world
            .get_entity_by_uuid(neighbor_id)
            .ok_or("missing neighbor")?;
        neighbor
            .get_container_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(2, &Item::EMERALD));
        let target = CENTER.add_raw(512.0, 0.0, 0.0);
        let other = if matches!(case, RefusedMove::Nether) {
            let owner = server.clone();
            tokio::task::spawn_blocking(move || {
                owner.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
            })
            .await??
        } else {
            world.clone()
        };
        let path = refused_region(
            &other,
            pumpkin_util::math::vector2::Vector2::new(32, 0),
            None,
        )?;
        if matches!(case, RefusedMove::Nether) {
            let Some(Teleported::ToWorld(_)) = vehicle.get_entity().teleport_and_return(
                target,
                None,
                None,
                &other,
                TeleportCause::Unknown,
            ) else {
                return Err("missing transfer".into());
            };
        } else {
            vehicle.get_entity().set_pos(target);
        }
        let before = std::fs::read(&path)?;
        if matches!(case, RefusedMove::Nether) {
            world.save().await?;
            assert!(other.save().await.is_err());
            other.level.shutdown().await;
        } else if matches!(case, RefusedMove::Return) {
            crate::world::vehicle_tests::return_boat_after_capture(&world, vehicle).await?;
        } else {
            world.remove_entities_in_chunks([source]).await;
            assert!(!chunk.live.load(std::sync::atomic::Ordering::Acquire));
            assert!(world.save().await.is_err());
        }
        world.level.shutdown().await;
        assert_eq!(std::fs::read(path)?, before);
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(source).await;
        assert_eq!(chunk.data.lock().unwrap().len(), 2);
        reopened
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let neighbor = reopened
            .get_entity_by_uuid(neighbor_id)
            .ok_or("lost neighbor")?;
        let updated = neighbor.get_container_inventory().unwrap().get_stack(0);
        assert_eq!((updated.item, updated.item_count), (&Item::EMERALD, 2));
        let saved = reopened
            .get_entity_by_uuid(id)
            .ok_or("missing saved vehicle")?;
        let cargo = saved.get_container_inventory().unwrap().get_stack(0);
        assert_eq!(
            (cargo.item, cargo.item_count),
            (&pumpkin_data::item::Item::DIAMOND, 1)
        );
        reopened.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refused_mob_preserves_its_source_without_blocking_healthy_cargo() -> TestResult {
        use crate::entity::passive::cow::CowEntity;
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (_server, initial) = vehicle_world(&folder).await?;
        let cow = CowEntity::new(Entity::new(initial.clone(), CENTER, &EntityType::COW));
        let other = CowEntity::new(Entity::new(initial.clone(), CENTER, &EntityType::COW));
        let boat = loaded_chest_boat(&initial);
        let source = boat.get_entity().chunk_pos.load();
        let cow_id = cow.get_entity().entity_uuid;
        let other_id = other.get_entity().entity_uuid;
        let boat_id = boat.get_entity().entity_uuid;
        assert!(initial.spawn_entity(cow));
        assert!(initial.spawn_entity(other));
        assert!(initial.spawn_entity(boat));
        initial.save().await?;
        initial.level.shutdown().await;
        let (_server, world) = vehicle_world(&folder).await?;
        let chunk = world.level.get_entity_chunk(source).await;
        assert_eq!(
            world
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?
                .len(),
            3
        );
        let cow = world.get_entity_by_uuid(cow_id).ok_or("missing cow")?;
        cow.get_entity().set_pos(CENTER.add_raw(512.0, 0.0, 0.0));
        let path = refused_region(&world, cow.get_entity().chunk_pos.load(), None)?;
        let before = std::fs::read(&path)?;
        let other = world
            .get_entity_by_uuid(other_id)
            .ok_or("missing other cow")?;
        other.get_entity().set_pos(CENTER.add_raw(32.0, 0.0, 0.0));
        let destination = other.get_entity().chunk_pos.load();
        let boat = world.get_entity_by_uuid(boat_id).ok_or("missing boat")?;
        boat.get_container_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(2, &Item::EMERALD));
        assert!(world.save().await.is_err());
        assert!(world.save().await.is_err());
        world.level.shutdown().await;
        assert_eq!(std::fs::read(&path)?, before);
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(source).await;
        let records = chunk.data.lock().unwrap().clone();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records
                .iter()
                .filter(|tag| tag.get_uuid("UUID") == Some(cow_id))
                .count(),
            1
        );
        reopened
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let saved = reopened
            .get_entity_by_uuid(boat_id)
            .ok_or("missing saved boat")?;
        let cargo = saved.get_container_inventory().unwrap().get_stack(0);
        assert_eq!((cargo.item, cargo.item_count), (&Item::EMERALD, 2));
        let moved = reopened.level.get_entity_chunk(destination).await;
        let records = moved.data.lock().unwrap().clone();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].get_uuid("UUID"), Some(other_id));
        reopened.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn corrupt_entity_chunk_archives_the_boat_and_admits_the_rider() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = loaded_chest_boat(&world);
        let id = owner.gameprofile.id;
        let pos = boat.get_entity().chunk_pos.load();
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        owner.remove().await;
        disk.handle_player_leave(&owner)?;
        let data = disk.load_data(&id)?.ok_or("missing saved rider")?;
        assert!(
            data.get_compound("RootVehicle")
                .and_then(|root| root.get_compound("Entity"))
                .is_some()
        );
        world.level.shutdown().await;
        let path = refused_region(&world, pos, None)?;
        let before = std::fs::read(&path)?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (rider, _peer) =
            crate::world::vehicle_tests::java_rider_with_uuid(&server, &world, "Owner", id)?;
        rider.read_custom_nbt(&data);
        world.hand_back_vehicle(&rider, disk).await?;
        assert_archived_import(disk, id, &data)?;
        assert!(!rider.get_entity().has_vehicle());
        assert!(
            world
                .get_entity_by_uuid(boat.get_entity().entity_uuid)
                .is_none()
        );
        world.level.shutdown().await;
        assert_eq!(std::fs::read(path)?, before);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dismount_in_refused_chunk_preserves_player_progress() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let id = owner.gameprofile.id;
        let boat = loaded_chest_boat(&world);
        let uuid = boat.get_entity().entity_uuid;
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        owner.disconnect_and_save(&server).await;
        let (rider, _peer) =
            crate::world::vehicle_tests::java_rider_with_uuid(&server, &world, "Owner", id)?;
        rider.read_custom_nbt(&disk.load_data(&id)?.ok_or("missing saved rider")?);
        world.hand_back_vehicle(&rider, disk).await?;
        let live = world
            .get_entity_by_uuid(uuid)
            .ok_or("missing returned boat")?;
        rider.try_restore_vehicle(&live);
        assert!(rider.get_entity().has_vehicle());
        let prior = disk.load_data(&id)?.ok_or("missing attachment")?;
        live.get_entity().set_pos(CENTER.add_raw(512.0, 0.0, 0.0));
        let pos = live.get_entity().chunk_pos.load();
        let path = refused_region(&world, pos, None)?;
        let before = std::fs::read(&path)?;
        place_diamond(&rider, live.as_ref(), true);
        live.get_container_inventory().unwrap().set_stack(
            0,
            pumpkin_data::item_stack::ItemStack::new(2, &pumpkin_data::item::Item::EMERALD),
        );
        assert!(live.get_entity().remove_passenger(rider.entity_id()));
        disk.extract_data_and_save_player(&rider)?;
        assert_archived_import(disk, id, &prior)?;
        let archive = std::fs::read_dir(disk.storage.get_data_path())?
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{id}_dismount_"))
            })
            .ok_or("missing dismount archive")?;
        let tree = pumpkin_nbt::nbt_compress::read_gzip_compound_tag(std::fs::File::open(
            archive.path(),
        )?)?;
        assert_eq!(tree.get_uuid("UUID"), Some(uuid));
        let items = tree.get_list("Items").ok_or("missing cargo")?;
        assert_eq!(items.len(), 1);
        let stack = items[0].extract_compound().ok_or("missing stack")?;
        assert_eq!(stack.get_string("id"), Some("minecraft:emerald"));
        assert_eq!(stack.get_int("count"), Some(2));
        rider.remove().await;
        disk.handle_player_leave(&rider)?;
        disk.settle_departure(&server, id).await?;
        let saved = disk.load_data(&id)?.ok_or("missing save")?;
        assert_eq!(saved.get_list("Inventory").unwrap().len(), 1);
        assert!(saved.get("RootVehicle").is_none());
        let (back, _peer) =
            crate::world::vehicle_tests::java_rider_with_uuid(&server, &world, "Owner", id)?;
        back.read_custom_nbt(&saved);
        world.hand_back_vehicle(&back, disk).await?;
        assert!(!back.get_entity().has_vehicle());
        live.get_entity().set_pos(CENTER.add_raw(32.0, 0.0, 0.0));
        disk.extract_data_and_save_player(&back)?;
        world.save().await?;
        world.level.shutdown().await;
        assert_eq!(std::fs::read(path)?, before);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refused_handback_destination_keeps_the_last_durable_boat() -> TestResult {
        use pumpkin_world::chunk::io::region_of;
        for version in [Some(i32::MAX), None] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let boat = loaded_chest_boat(&world);
            let id = boat.get_entity().entity_uuid;
            let original = boat.get_entity().chunk_pos.load();
            let data = imported_boat(boat.as_ref());
            disk.storage
                .save_player_data(&owner.gameprofile.id, data.clone())?;
            owner.read_custom_nbt(&data);
            world.hand_back_vehicle(&owner, disk).await?;
            let live = world.get_entity_by_uuid(id).ok_or("missing handback")?;
            live.get_entity().set_pos(CENTER.add_raw(512.0, 0.0, 0.0));
            let destination = live.get_entity().chunk_pos.load();
            let region = region_of(destination);
            assert_ne!(region_of(original), region);
            let path = refused_region(&world, destination, version)?;
            let healthy = loaded_chest_boat(&world);
            healthy.get_entity().set_pos(CENTER.add_raw(64.0, 0.0, 0.0));
            let healthy_pos = healthy.get_entity().chunk_pos.load();
            let healthy_id = healthy.get_entity().entity_uuid;
            assert!(world.spawn_entity(healthy));
            let before = std::fs::read(&path)?;
            assert!(world.save().await.is_err());
            let (_check, saved) = vehicle_world(&folder).await?;
            let good = saved
                .level
                .load_entity_chunk(healthy_pos)
                .await
                .ok_or("healthy chunk refused")?;
            let boats = saved.activate_entity_chunk(&good).ok_or("already active")?;
            let saved_healthy = boats.len() == 1;
            saved.level.shutdown().await;
            world
                .remove_entities_in_chunks([destination, healthy_pos])
                .await;
            let unloaded_healthy = world.get_entity_by_uuid(healthy_id).is_none();
            assert_eq!(
                (saved_healthy, unloaded_healthy),
                (true, true),
                "independent save and unload"
            );
            assert_eq!(boats.len(), 1);
            assert_eq!(boats[0].get_entity().entity_uuid, healthy_id);
            assert_eq!(
                boats[0]
                    .get_container_inventory()
                    .unwrap()
                    .get_stack(0)
                    .item,
                &pumpkin_data::item::Item::DIAMOND
            );
            assert!(world.get_entity_by_uuid(id).is_some());
            assert!(world.level.get_entity_chunk_sync(&destination).is_none());
            world.level.shutdown().await;
            assert_eq!(std::fs::read(&path)?, before);
            let (_reader, reopened) = vehicle_world(&folder).await?;
            let source = reopened
                .level
                .load_entity_chunk(original)
                .await
                .ok_or("missing source")?;
            let boats = reopened
                .activate_entity_chunk(&source)
                .ok_or("already active")?;
            assert_eq!(boats.len(), 1);
            assert_eq!(boats[0].get_entity().entity_uuid, id);
            let inventory = boats[0]
                .get_container_inventory()
                .ok_or("missing boat cargo")?;
            let cargo = inventory.get_stack(0);
            assert_eq!(cargo.item, &pumpkin_data::item::Item::DIAMOND);
            assert_eq!(cargo.item_count, 1);
            reopened.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[expect(
        clippy::too_many_lines,
        reason = "Keep the two activation orders in one restart scenario"
    )]
    async fn moved_handback_keeps_only_the_latest_cargo_before_chunk_activation() -> TestResult {
        use pumpkin_nbt::tag::NbtTag;
        for activate_source in [false, true] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let boat = loaded_chest_boat(&world);
            let id = boat.get_entity().entity_uuid;
            let original = boat.get_entity().chunk_pos.load();
            let mut data = imported_boat(boat.as_ref());
            let passenger = Uuid::new_v4();
            let mut pig = NbtCompound::new();
            pig.put_uuid("UUID", passenger);
            pig.put_string("id", "minecraft:pig".into());
            let Some(NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle") else {
                panic!("missing root")
            };
            let Some(NbtTag::Compound(tree)) = root.child_tags.get_mut("Entity") else {
                panic!("missing boat")
            };
            tree.put_list("Passengers", vec![NbtTag::Compound(pig)]);
            disk.storage
                .save_player_data(&owner.gameprofile.id, data.clone())?;
            owner.read_custom_nbt(&data);
            world.hand_back_vehicle(&owner, disk).await?;
            let live = world.get_entity_by_uuid(id).ok_or("missing handback")?;
            assert!(
                !world
                    .level
                    .live_entity_chunk_positions()
                    .contains(&original)
            );
            if activate_source {
                let chunk = world.level.get_entity_chunk(original).await;
                assert!(
                    world
                        .activate_entity_chunk(&chunk)
                        .ok_or("already active")?
                        .is_empty()
                );
            }
            live.get_entity().set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
            let current = live.get_entity().chunk_pos.load();
            assert_ne!(original, current);
            live.get_container_inventory().unwrap().set_stack(
                0,
                pumpkin_data::item_stack::ItemStack::new(2, &pumpkin_data::item::Item::EMERALD),
            );
            let unrelated = loaded_chest_boat(&world);
            unrelated
                .get_entity()
                .set_pos(CENTER.add_raw(80.0, 0.0, 0.0));
            let unrelated_pos = unrelated.get_entity().chunk_pos.load();
            assert!(world.spawn_entity(unrelated.clone()));
            save_with_busy_cargo(&world, live.as_ref()).await;
            let (_reader, prior) = vehicle_world(&folder).await?;
            let independent = prior.level.get_entity_chunk(unrelated_pos).await;
            assert!(
                independent
                    .data
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|tag| tag.get_uuid("UUID") == Some(unrelated.get_entity().entity_uuid))
            );
            let chunk = prior.level.get_entity_chunk(original).await;
            let prior_boats = prior
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?;
            assert_eq!(prior_boats.len(), 2);
            assert_eq!(
                prior_boats[0]
                    .get_container_inventory()
                    .unwrap()
                    .get_stack(0)
                    .item,
                &pumpkin_data::item::Item::DIAMOND
            );
            prior.level.shutdown().await;
            if activate_source {
                // Source-only unload does not capture the destination.
                world.remove_entities_in_chunks([original]).await;
                assert!(
                    !world
                        .level
                        .live_entity_chunk_positions()
                        .contains(&original)
                );
                world.level.sync_entity_chunks(&[original]).await?;
                let (_reader, saved) = vehicle_world(&folder).await?;
                let chunk = saved.level.get_entity_chunk(original).await;
                let old = saved
                    .activate_entity_chunk(&chunk)
                    .ok_or("already active")?;
                assert_eq!(old.len(), 2);
                assert_eq!(
                    old[0].get_container_inventory().unwrap().get_stack(0).item,
                    &pumpkin_data::item::Item::DIAMOND
                );
                saved.level.shutdown().await;
            }
            world.save().await?;
            world.level.shutdown().await;
            for order in [[original, current], [current, original]] {
                let (_reader, reopened) = vehicle_world(&folder).await?;
                for pos in order {
                    let chunk = reopened.level.get_entity_chunk(pos).await;
                    assert_eq!(
                        chunk
                            .data
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|record| record.get_uuid("UUID") == Some(id))
                            .count(),
                        usize::from(pos == current)
                    );
                    let restored = reopened
                        .activate_entity_chunk(&chunk)
                        .ok_or("already active")?;
                    assert_eq!(restored.len(), 2 * usize::from(pos == current));
                }
                assert!(reopened.get_entity_by_uuid(passenger).is_some());
                let restored = reopened.get_entity_by_uuid(id).ok_or("missing boat")?;
                let cargo = restored.get_container_inventory().unwrap().get_stack(0);
                assert_eq!(cargo.item, &pumpkin_data::item::Item::EMERALD);
                assert_eq!(cargo.item_count, 2);
                reopened.level.shutdown().await;
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dormant_handback_retires_its_previous_chunk() -> TestResult {
        check_handback_destination(Destination::Dormant).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn handback_unloads_retire_the_original_cargo() -> TestResult {
        for case in [
            HandbackUnload::Separate,
            HandbackUnload::Joint,
            HandbackUnload::Destroyed,
        ] {
            check_unloaded_handback(case).await?;
        }
        Ok(())
    }

    #[derive(Debug)]
    enum HandbackUnload {
        Separate,
        Joint,
        Destroyed,
    }

    async fn check_unloaded_handback(case: HandbackUnload) -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = loaded_chest_boat(&world);
        let id = boat.get_entity().entity_uuid;
        let source = boat.get_entity().chunk_pos.load();
        let data = imported_boat(boat.as_ref());
        disk.storage
            .save_player_data(&owner.gameprofile.id, data.clone())?;
        owner.read_custom_nbt(&data);
        world.hand_back_vehicle(&owner, disk).await?;
        let chunk = world.level.get_entity_chunk(source).await;
        assert!(
            world
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?
                .is_empty()
        );
        let live = world.get_entity_by_uuid(id).ok_or("missing handback")?;
        live.get_entity().set_pos(CENTER.add_raw(32.0, 0.0, 0.0));
        let target = live.get_entity().chunk_pos.load();
        live.get_container_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(2, &Item::EMERALD));
        if matches!(case, HandbackUnload::Joint) {
            world.remove_entities_in_chunks([source, target]).await;
            world.level.sync_entity_chunks(&[source, target]).await?;
        } else {
            for pos in [source, target] {
                if pos == target && matches!(case, HandbackUnload::Destroyed) {
                    world.remove_entity(live.as_ref());
                }
                world.remove_entities_in_chunks([pos]).await;
                world.level.sync_entity_chunks(&[pos]).await?;
            }
        }
        assert!(world.get_entity_by_uuid(id).is_none());
        for order in [[source, target], [target, source]] {
            let (_reader, reopened) = vehicle_world(&folder).await?;
            for pos in order {
                let chunk = reopened.level.get_entity_chunk(pos).await;
                {
                    let records = chunk.data.lock().unwrap();
                    assert_eq!(
                        records.len(),
                        usize::from(pos == target),
                        "{case:?} at {pos:?}"
                    );
                    if pos == target && matches!(case, HandbackUnload::Destroyed) {
                        // Destruction leaves the dropped stack, not a second boat inventory.
                        assert_ne!(records[0].get_uuid("UUID"), Some(id));
                        assert_eq!(
                            records[0].get_compound("Item"),
                            ItemStack::new(2, &Item::EMERALD).to_nbt().as_ref()
                        );
                    }
                }
                reopened
                    .activate_entity_chunk(&chunk)
                    .ok_or("already active")?;
            }
            if matches!(case, HandbackUnload::Destroyed) {
                assert!(reopened.get_entity_by_uuid(id).is_none());
                reopened.level.shutdown().await;
                continue;
            }
            let saved = reopened
                .get_entity_by_uuid(id)
                .ok_or("missing moved boat")?;
            let cargo = saved.get_container_inventory().unwrap().get_stack(0);
            assert_eq!((cargo.item, cargo.item_count), (&Item::EMERALD, 2));
            reopened.level.shutdown().await;
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transferred_handback_retires_its_previous_dimension() -> TestResult {
        check_handback_destination(Destination::Nether).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mounted_logout_retires_old_handback_across_two_restarts() -> TestResult {
        check_handback_destination(Destination::Player).await
    }

    async fn save_with_busy_cargo(world: &crate::world::World, live: &dyn EntityBase) {
        let inventory = live.get_container_inventory().unwrap();
        let mut save = std::pin::pin!(world.save());
        let result = std::future::poll_fn(|cx| {
            let mut result = std::task::Poll::Pending;
            assert!(inventory.update_stack(0, &mut |_| {
                result = save.as_mut().poll(cx);
                true
            }));
            result
        })
        .await;
        assert!(result.is_err());
    }

    #[derive(Clone, Copy)]
    enum Destination {
        Dormant,
        Nether,
        Player,
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Share the full transfer and reopen sequence across destination cases"
    )]
    async fn check_handback_destination(destination: Destination) -> TestResult {
        use crate::{
            entity::Teleported, plugin::api::events::player::player_teleport::TeleportCause,
        };
        use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
        async fn nether(
            server: Arc<crate::server::Server>,
        ) -> Result<Arc<crate::world::World>, Box<dyn std::error::Error>> {
            Ok(tokio::task::spawn_blocking(move || {
                server.try_create_world_with_seed("other".into(), Dimension::THE_NETHER, Some(12))
            })
            .await??)
        }
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = loaded_chest_boat(&world);
        let id = boat.get_entity().entity_uuid;
        let original = boat.get_entity().chunk_pos.load();
        let data = imported_boat(boat.as_ref());
        disk.storage
            .save_player_data(&owner.gameprofile.id, data.clone())?;
        owner.read_custom_nbt(&data);
        world.hand_back_vehicle(&owner, disk).await?;
        let mut live = world.get_entity_by_uuid(id).ok_or("missing handback")?;
        let target = CENTER.add_raw(16.0, 0.0, 0.0);
        if matches!(destination, Destination::Nether) {
            let other = nether(server.clone()).await?;
            let chunk = world.level.get_entity_chunk(original).await;
            assert!(
                world
                    .activate_entity_chunk(&chunk)
                    .ok_or("already active")?
                    .is_empty()
            );
            let Some(Teleported::ToWorld(away)) = live.get_entity().teleport_and_return(
                target,
                None,
                None,
                &other,
                TeleportCause::Unknown,
            ) else {
                return Err("missing transfer".into());
            };
            live = away;
        } else {
            live.get_entity().set_pos(target);
        }
        let current = live.get_entity().chunk_pos.load();
        live.get_container_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(2, &Item::EMERALD));
        match destination {
            Destination::Dormant => {
                world.remove_entities_in_chunks([current]).await;
                assert!(world.get_entity_by_uuid(id).is_none());
            }
            Destination::Player => {
                owner.try_restore_vehicle(&live);
                assert!(owner.get_entity().has_vehicle());
                owner.disconnect_and_save(&server).await;
                assert!(
                    disk.owned
                        .get(&id)
                        .is_some_and(|slot| slot.stored_with_player)
                );
                assert!(world.get_entity_by_uuid(id).is_none());
            }
            Destination::Nether => {
                let other = live.get_entity().world.load_full();
                for source_first in [true, false] {
                    if source_first {
                        world.save().await?;
                    }
                    save_with_busy_cargo(&other, live.as_ref()).await;
                    if !source_first {
                        world.save().await?;
                    }
                    if !source_first {
                        world.remove_entities_in_chunks([original]).await;
                        assert!(
                            !world
                                .level
                                .live_entity_chunk_positions()
                                .contains(&original)
                        );
                        world.level.sync_entity_chunks(&[original]).await?;
                    }
                    let (_reader, prior) = vehicle_world(&folder).await?;
                    let chunk = prior.level.get_entity_chunk(original).await;
                    let old = prior
                        .activate_entity_chunk(&chunk)
                        .ok_or("already active")?;
                    assert_eq!(old.len(), 1);
                    assert_eq!(
                        old[0].get_container_inventory().unwrap().get_stack(0).item,
                        &Item::DIAMOND
                    );
                    prior.level.shutdown().await;
                }
            }
        }
        if matches!(destination, Destination::Player) {
            let other = nether(server.clone()).await?;
            // A foreign save has no replacement proof of its own. It must
            // not queue cleanup that can outlive the private player tree.
            assert!(
                disk.stale_vehicle_records(&other, Some(&super::VehicleSnapshot::default()))
                    .is_empty()
            );
            other.level.shutdown().await;
        }
        if matches!(destination, Destination::Nether) {
            server.shutdown().await;
        } else {
            world.shutdown().await?;
        }
        if matches!(destination, Destination::Player) {
            let (reader, reopened) = vehicle_world(&folder).await?;
            let storage = &reader.player_data_storage;
            let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
                &reader,
                &reopened,
                "Owner",
                owner.gameprofile.id,
            )?;
            rider.read_custom_nbt(
                &storage
                    .load_data(&owner.gameprofile.id)?
                    .ok_or("missing saved ride")?,
            );
            assert!(rider.embedded_vehicle().is_some(), "missing private tree");
            reopened.hand_back_vehicle(&rider, storage).await?;
            assert!(
                reopened.get_entity_by_uuid(id).is_some(),
                "private tree rejected"
            );
            reopened.shutdown().await?;
        }
        let (reader, reopened) = vehicle_world(&folder).await?;
        let source = reopened.level.get_entity_chunk(original).await;
        assert!(
            source
                .data
                .lock()
                .unwrap()
                .iter()
                .all(|record| record.get_uuid("UUID") != Some(id))
        );
        let dest = if matches!(destination, Destination::Nether) {
            nether(reader.clone()).await?
        } else {
            reopened.clone()
        };
        let chunk = dest.level.get_entity_chunk(current).await;
        let restored = dest.activate_entity_chunk(&chunk).ok_or("already active")?;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].get_entity().entity_uuid, id);
        let stack = restored[0].get_container_inventory().unwrap().get_stack(0);
        assert_eq!(stack.item, &Item::EMERALD);
        assert_eq!(stack.item_count, 2);
        if !Arc::ptr_eq(&dest, &reopened) {
            dest.level.shutdown().await;
        }
        reopened.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compact_uuid_copy_cannot_claim_a_world_vehicle() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let boat = loaded_chest_boat(&world);
        let uuid = boat.get_entity().entity_uuid;
        let pos = boat.get_entity().chunk_pos.load();
        assert!(world.spawn_entity(boat.clone()));
        world.save().await?;
        let id = Uuid::new_v4();
        let mut data = imported_boat(boat.as_ref());
        let Some(pumpkin_nbt::tag::NbtTag::Compound(root)) = data.child_tags.get_mut("RootVehicle")
        else {
            panic!("missing import")
        };
        root.put_bool("PumpkinOwned", true);
        disk.storage.save_player_data(&id, NbtCompound::new())?;
        let copy = disk
            .storage
            .get_data_path()
            .join(format!("{}.dat", id.simple()));
        std::fs::write(
            copy,
            pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(data)?,
        )?;
        world.level.shutdown().await;
        let (reader, reopened) = vehicle_world(&folder).await?;
        assert!(
            reader
                .player_data_storage
                .load_data(&id)?
                .unwrap()
                .get("RootVehicle")
                .is_none()
        );
        let chunk = reopened.level.get_entity_chunk(pos).await;
        let restored = reopened
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].get_entity().entity_uuid, uuid);
        reopened.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn destroyed_handback_is_removed_before_chunk_activation() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let uuid = boat.get_entity().entity_uuid;
        let pos = boat.get_entity().chunk_pos.load();
        owner.remove().await;
        server.player_data_storage.handle_player_leave(&owner)?;
        world.level.shutdown().await;
        let (reader, restored) = vehicle_world(&folder).await?;
        let disk = &reader.player_data_storage;
        let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
            &reader,
            &restored,
            "Owner",
            owner.gameprofile.id,
        )?;
        rider.read_custom_nbt(
            &disk
                .load_data(&owner.gameprofile.id)?
                .ok_or("missing source")?,
        );
        restored.hand_back_vehicle(&rider, disk).await?;
        let vehicle = restored.get_entity_by_uuid(uuid).ok_or("missing vehicle")?;
        assert!(!restored.level.live_entity_chunk_positions().contains(&pos));
        assert!(restored.discard_entity(vehicle.as_ref()));
        restored.save().await?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(pos).await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .all(|record| record.get_uuid("UUID") != Some(uuid))
        );
        reopened.level.shutdown().await;
        restored.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn malformed_vehicle_attachment_archives_the_selected_source() -> TestResult {
        use pumpkin_nbt::tag::NbtTag;
        for case in 0..3 {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let id = owner.gameprofile.id;
            let mut tree = NbtCompound::new();
            let boat = Uuid::new_v4();
            tree.put_uuid("UUID", boat);
            tree.put_string("id", "minecraft:oak_chest_boat".into());
            tree.put_list("Items", vec![NbtTag::Int(7)]);
            let mut root = NbtCompound::new();
            root.put_compound("Entity", tree.clone());
            root.put_bool("PumpkinOwned", true);
            if case != 0 {
                root.put_string("Attach", "broken".into());
            }
            let mut data = NbtCompound::new();
            data.put_compound("RootVehicle", root);
            let bytes = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(data)?;
            let path = disk.storage.get_player_data_path(&id);
            if case == 0 {
                std::fs::write(&path, &bytes)?;
                disk.index_vehicle_owners()?;
                let mut stale = vec![tree];
                disk.filter_claims(&world, owner.get_entity().chunk_pos.load(), &mut stale);
                assert!(stale.is_empty());
            } else {
                if case == 2 {
                    std::fs::write(&path, b"corrupt")?;
                }
                std::fs::write(path.with_extension("dat_old"), &bytes)?;
            }
            let (other, _other_peer) = java_rider(&server, &world, "Other")?;
            if case == 0 {
                for player in [id, other.gameprofile.id] {
                    disk.vehicles
                        .pending_members
                        .entry(player)
                        .or_default()
                        .insert(boat);
                }
            }
            owner.read_custom_nbt(&disk.load_data(&id)?.ok_or("missing source")?);
            world.hand_back_vehicle(&owner, disk).await?;
            assert!(disk.load_data(&id)?.unwrap().get("RootVehicle").is_none());
            let archive = std::fs::read_dir(disk.storage.get_data_path())?
                .flatten()
                .find(|entry| entry.file_name().to_string_lossy().contains("_vehicle_"))
                .ok_or("missing archive")?;
            assert_eq!(std::fs::read(archive.path())?, bytes);
            if case == 0 {
                assert!(disk.has_vehicle_claim(boat));
                for rider in [&owner, &other] {
                    disk.extract_data_and_save_player(rider)?;
                    rider.disconnect_and_save(&server).await;
                    disk.settle_departure(&server, rider.gameprofile.id).await?;
                    assert!(disk.begin_login(rider.gameprofile.id).is_some());
                }
            }
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_world_source_is_retired_before_the_second_restart() -> TestResult {
        for (fail, rollback) in [(true, false), (false, true), (false, false)] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let player_id = owner.gameprofile.id;
            let boat = loaded_chest_boat(&world);
            let id = boat.get_entity().entity_uuid;
            let pos = boat.get_entity().chunk_pos.load();
            assert!(world.spawn_entity(boat.clone()));
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), owner.clone())
            );
            disk.extract_data_and_save_player(&owner)?;
            let path = disk.storage.get_player_data_path(&player_id);
            let blocked = path.with_extension("tmp");
            let primary = path.clone();
            let capture = world.clone();
            let moving = boat.clone();
            *disk.vehicles.before_publish.lock().unwrap() = Some(Box::new(move || {
                moving.get_entity().set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
                tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(capture.save())
                })
                .unwrap();
                std::fs::copy(&primary, primary.with_extension("prior")).unwrap();
                if fail {
                    std::fs::create_dir(primary.with_extension("tmp")).unwrap();
                }
            }));
            let result = disk.extract_data_and_save_player(&owner);
            if fail {
                assert!(result.is_err());
                std::fs::remove_dir(blocked)?;
            } else {
                result?;
                if rollback {
                    std::fs::copy(path.with_extension("prior"), &path)?;
                }
            }
            let competing = boat.get_entity().chunk_pos.load();
            assert_ne!(competing, pos);
            world.level.shutdown().await;
            let (reader, reopened) = vehicle_world(&folder).await?;
            let storage = &reader.player_data_storage;
            let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
                &reader, &reopened, "Owner", player_id,
            )?;
            rider.read_custom_nbt(&storage.load_data(&player_id)?.unwrap());
            reopened.hand_back_vehicle(&rider, storage).await?;
            assert_returned_chest_boat(&reopened, id)?;
            reopened.level.shutdown().await;
            let (_next, after) = vehicle_world(&folder).await?;
            let old = after.level.get_entity_chunk(competing).await;
            assert!(after.activate_entity_chunk(&old).unwrap().is_empty());
            let current = after.level.get_entity_chunk(pos).await;
            assert_eq!(after.activate_entity_chunk(&current).unwrap().len(), 1);
            assert_returned_chest_boat(&after, id)?;
            after.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disabled_saves_keep_private_cargo_hidden_until_reenabled() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let id = owner.gameprofile.id;
        let boat = loaded_chest_boat(&world);
        let uuid = boat.get_entity().entity_uuid;
        let data = imported_boat(boat.as_ref());
        disk.storage.save_player_data(&id, data)?;
        disk.claim_import(id, &[uuid])?;
        let path = disk.storage.get_player_data_path(&id);
        let original = std::fs::read(&path)?;
        let disabled =
            ServerPlayerData::new(disk.storage.get_data_path(), Duration::from_secs(60), false);
        disabled.index_vehicle_owners()?;
        let mut records = vec![
            imported_boat(boat.as_ref())
                .get_compound("RootVehicle")
                .unwrap()
                .get_compound("Entity")
                .unwrap()
                .clone(),
        ];
        disabled.filter_claims(&world, boat.get_entity().chunk_pos.load(), &mut records);
        assert!(records.is_empty());
        assert!(disabled.load_data(&id)?.is_none());
        disabled.storage.save_player_data(&id, NbtCompound::new())?;
        assert_eq!(std::fs::read(&path)?, original);
        let enabled =
            ServerPlayerData::new(disk.storage.get_data_path(), Duration::from_secs(60), true);
        enabled.index_vehicle_owners()?;
        owner.read_custom_nbt(&enabled.load_data(&id)?.unwrap());
        world.hand_back_vehicle(&owner, &enabled).await?;
        assert_returned_chest_boat(&world, uuid)?;
        std::fs::create_dir(disk.storage.get_player_data_path(&Uuid::new_v4()))?;
        assert!(disabled.index_vehicle_owners().is_err());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vehicle_transfer_guard_prevents_concurrent_world_omission() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let tree = crate::entity::PassengerTree::capture(boat.clone());
        disk.extract_data_and_save_player(&owner)?;
        assert!(tree.saved_by_player());
        let capture = world.clone();
        let id = boat.get_entity().entity_uuid;
        let pos = boat.get_entity().chunk_pos.load();
        *disk.vehicles.before_publish.lock().unwrap() = Some(Box::new(move || {
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(capture.save())
            })
            .unwrap();
        }));
        disk.extract_data_and_save_player(&owner)?;
        assert!(tree.saved_by_player());
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(pos).await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .any(|record| record.get_uuid("UUID") == Some(id))
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dormant_activation_is_location_specific() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        disk.extract_data_and_save_player(&owner)?;
        let saved = owner.persisted_tree.load_full().unwrap();
        let pos = boat.get_entity().chunk_pos.load();
        disk.record_chunk(&world, pos, std::slice::from_ref(saved.as_ref()), true);
        for (at, count) in [
            (pumpkin_util::math::vector2::Vector2::new(1, 0), 0),
            (pos, 1),
            (pos, 0),
        ] {
            let mut records = vec![(*saved).clone()];
            disk.filter_claims(&world, at, &mut records);
            assert_eq!(records.len(), count);
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn new_passenger_retires_its_previous_record_on_dismount() -> TestResult {
        use crate::entity::passive::cow::CowEntity;
        for (leaves_before_retry, destroyed) in
            [(false, false), (true, false), (true, true), (false, true)]
        {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let boat = mount_boat(&owner);
            let hull = boat.get_entity();
            let target = hull.chunk_pos.load();
            disk.extract_data_and_save_player(&owner)?;
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                CENTER.add_raw(16.0, 0.0, 0.0),
                &EntityType::COW,
            ));
            let source = cow.get_entity().chunk_pos.load();
            let id = cow.get_entity().entity_uuid;
            assert!(world.spawn_entity(cow.clone()));
            world.save().await?;
            cow.get_entity().set_pos(CENTER);
            assert!(hull.add_passenger_forced(boat.clone(), cow.clone()));
            assert!(hull.remove_passenger(owner.entity_id()));
            if destroyed && !leaves_before_retry {
                let capture = world.clone();
                let passenger = cow.clone();
                *world.before_checkpoint_flush.lock().unwrap() = Some(Box::new(move || {
                    assert!(capture.discard_entity(passenger.as_ref()));
                }));
                assert!(disk.extract_data_and_save_player(&owner).is_err());
            }
            if leaves_before_retry {
                world
                    .fail_checkpoint_after_write
                    .store(true, std::sync::atomic::Ordering::Release);
                assert!(disk.extract_data_and_save_player(&owner).is_err());
                assert!(
                    disk.vehicles
                        .pending_members
                        .get(&owner.gameprofile.id)
                        .is_some_and(|members| members.contains(&id))
                );
                assert!(!disk.vehicles.owners.lock().unwrap().contains_key(&id));
                assert!(hull.remove_passenger(cow.get_entity().entity_id));
                cow.get_entity().set_pos(CENTER);
                if destroyed {
                    assert!(world.discard_entity(cow.as_ref()));
                }
            }
            disk.extract_data_and_save_player(&owner)?;
            assert!(
                !disk
                    .vehicles
                    .pending_members
                    .contains_key(&owner.gameprofile.id)
            );
            for order in [[source, target], [target, source]] {
                let (_reader, reopened) = vehicle_world(&folder).await?;
                for pos in order {
                    let chunk = reopened.level.get_entity_chunk(pos).await;
                    let restored = reopened
                        .activate_entity_chunk(&chunk)
                        .ok_or("already active")?;
                    assert_eq!(
                        restored.len(),
                        if pos == source {
                            0
                        } else if destroyed {
                            1
                        } else {
                            2
                        }
                    );
                }
                if destroyed {
                    assert!(reopened.get_entity_by_uuid(id).is_none());
                    reopened.level.shutdown().await;
                    continue;
                }
                let rider = reopened.get_entity_by_uuid(id).ok_or("missing passenger")?;
                if leaves_before_retry {
                    assert!(!rider.get_entity().has_vehicle());
                } else {
                    assert_eq!(
                        rider
                            .get_entity()
                            .get_vehicle()
                            .ok_or("not mounted")?
                            .get_entity()
                            .entity_uuid,
                        hull.entity_uuid
                    );
                }
                reopened.level.shutdown().await;
            }
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[test]
    fn unsynced_owner_does_not_settle_another_riders_pending_checkpoint() {
        let state = super::VehicleWrites::default();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let boat = Uuid::new_v4();
        state.pending_members.entry(first).or_default().insert(boat);
        assert!(
            state
                .publish(second, &[boat], &mut || Ok(Err(std::io::Error::other(
                    "sync failed"
                ))))
                .is_err()
        );
        let mut ids = Vec::new();
        state.include_pending(first, &mut ids);
        assert_eq!(ids, [boat]);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Rider {
        None,
        AlreadyAboard,
        BoardsLater,
        LogsOut,
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dismount_retires_the_new_parents_previous_cargo() -> TestResult {
        check_parent_cargo(false, Rider::None).await?;
        check_parent_cargo(true, Rider::None).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pending_parent_already_has_an_online_owner() -> TestResult {
        check_parent_cargo(true, Rider::AlreadyAboard).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pending_parent_gains_an_online_owner() -> TestResult {
        check_parent_cargo(true, Rider::BoardsLater).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pending_parent_retires_with_an_offline_owner() -> TestResult {
        check_parent_cargo(true, Rider::LogsOut).await
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep the rider changes and disk assertions in one shared fixture"
    )]
    async fn check_parent_cargo(leaves_before_retry: bool, rider: Rider) -> TestResult {
        use crate::entity::passive::cow::CowEntity;
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let cow = CowEntity::new(Entity::new(world.clone(), CENTER, &EntityType::COW));
        let id = cow.get_entity().entity_uuid;
        assert!(world.spawn_entity(cow.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), cow.clone())
        );
        disk.extract_data_and_save_player(&owner)?;
        let parent = loaded_chest_boat(&world);
        parent.get_entity().set_pos(CENTER.add_raw(32.0, 0.0, 0.0));
        let source = parent.get_entity().chunk_pos.load();
        assert!(world.spawn_entity(parent.clone()));
        world.save().await?;
        assert!(world.discard_entity(boat.as_ref()));
        let target_pos = CENTER.add_raw(16.0, 0.0, 0.0);
        parent.get_entity().set_pos(target_pos);
        cow.get_entity().set_pos(target_pos);
        let target = parent.get_entity().chunk_pos.load();
        parent
            .get_container_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(2, &Item::EMERALD));
        let board = || -> TestResult<_> {
            let (second, peer) = java_rider(&server, &world, "Second")?;
            assert!(
                parent
                    .get_entity()
                    .add_passenger_forced(parent.clone(), second.clone())
            );
            Ok((second, peer))
        };
        let earlier = if rider == Rider::AlreadyAboard {
            let second = board()?;
            disk.extract_data_and_save_player(&second.0)?;
            Some(second)
        } else {
            None
        };
        assert!(
            parent
                .get_entity()
                .add_passenger_forced(parent.clone(), cow.clone())
        );
        if leaves_before_retry {
            world
                .fail_checkpoint_after_write
                .store(true, std::sync::atomic::Ordering::Release);
            assert!(disk.extract_data_and_save_player(&owner).is_err());
            assert!(
                parent
                    .get_entity()
                    .remove_passenger(cow.get_entity().entity_id)
            );
            cow.get_entity().set_pos(target_pos);
        }
        if rider != Rider::None {
            let (second, _second_peer) = match earlier {
                Some(second) => second,
                None => board()?,
            };
            if rider == Rider::BoardsLater {
                disk.extract_data_and_save_player(&second)?;
            }
            if rider != Rider::LogsOut {
                disk.extract_data_and_save_player(&owner)?;
                assert!(
                    !disk
                        .vehicles
                        .pending_members
                        .contains_key(&owner.gameprofile.id)
                );
            }
            second.disconnect_and_save(&server).await;
            assert!(
                world
                    .get_entity_by_uuid(parent.get_entity().entity_uuid)
                    .is_none()
            );
            if rider == Rider::LogsOut {
                owner.remove().await;
                let blocked = disk
                    .storage
                    .get_player_data_path(&owner.gameprofile.id)
                    .with_extension("tmp");
                std::fs::create_dir(&blocked)?;
                assert!(disk.handle_player_leave(&owner).is_err());
                std::fs::remove_dir(blocked)?;
                disk.settle_departure(&server, owner.gameprofile.id).await?;
            }
            let _login = disk
                .begin_login(owner.gameprofile.id)
                .ok_or("login blocked")?;
            let (reader, reopened) = vehicle_world(&folder).await?;
            let storage = &reader.player_data_storage;
            let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
                &reader,
                &reopened,
                "Second",
                second.gameprofile.id,
            )?;
            rider.read_custom_nbt(
                &storage
                    .load_data(&second.gameprofile.id)?
                    .ok_or("missing second rider")?,
            );
            reopened.hand_back_vehicle(&rider, storage).await?;
            let restored = reopened
                .get_entity_by_uuid(parent.get_entity().entity_uuid)
                .ok_or("lost boat")?;
            let cargo = restored.get_container_inventory().unwrap().get_stack(0);
            assert_eq!(cargo.item, &Item::EMERALD);
            assert_eq!(cargo.item_count, 2);
            reopened.level.shutdown().await;
            world.level.shutdown().await;
            return Ok(());
        }
        disk.extract_data_and_save_player(&owner)?;
        for order in [[source, target], [target, source]] {
            let (_reader, reopened) = vehicle_world(&folder).await?;
            for pos in order {
                let chunk = reopened.level.get_entity_chunk(pos).await;
                let restored = reopened
                    .activate_entity_chunk(&chunk)
                    .ok_or("already active")?;
                assert_eq!(restored.len(), if pos == source { 0 } else { 2 });
            }
            let rider = reopened.get_entity_by_uuid(id).ok_or("missing passenger")?;
            let vehicle = if leaves_before_retry {
                assert!(!rider.get_entity().has_vehicle());
                reopened
                    .get_entity_by_uuid(parent.get_entity().entity_uuid)
                    .ok_or("missing parent")?
            } else {
                rider.get_entity().get_vehicle().ok_or("missing vehicle")?
            };
            assert_eq!(
                vehicle.get_entity().entity_uuid,
                parent.get_entity().entity_uuid
            );
            let cargo = vehicle.get_container_inventory().unwrap().get_stack(0);
            assert_eq!(cargo.item, &Item::EMERALD);
            assert_eq!(cargo.item_count, 2);
            reopened.level.shutdown().await;
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn moving_after_chunk_sync_keeps_the_verified_copy() -> TestResult {
        for failed_sync in [false, true] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let boat = mount_boat(&owner);
            let hull = boat.get_entity();
            disk.extract_data_and_save_player(&owner)?;
            assert!(hull.remove_passenger(owner.entity_id()));
            let id = hull.entity_uuid;
            let pos = hull.chunk_pos.load();
            let captured = ServerPlayerData::vehicle_location(&server, id)?;
            if failed_sync {
                world
                    .fail_checkpoint_after_write
                    .store(true, std::sync::atomic::Ordering::Release);
                assert!(disk.extract_data_and_save_player(&owner).is_err());
                assert!(
                    disk.load_data(&owner.gameprofile.id)?
                        .unwrap()
                        .get_compound("RootVehicle")
                        .is_some()
                );
            } else {
                world
                    .checkpoint_dismount(&[id], None, &mut Vec::new())
                    .await?;
            }
            hull.set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
            if !failed_sync {
                assert!(
                    matches!(ServerPlayerData::prune_checkpoint(&server,&std::iter::once((id,captured)).collect()).await, Err(error) if error.kind()==std::io::ErrorKind::WouldBlock)
                );
            }
            let (_reader, reopened) = vehicle_world(&folder).await?;
            let chunk = reopened.level.get_entity_chunk(pos).await;
            assert!(
                chunk
                    .data
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|tag| tag.get_uuid("UUID") == Some(id))
            );
            reopened.level.shutdown().await;
            disk.extract_data_and_save_player(&owner)?;
            let (_next, after) = vehicle_world(&folder).await?;
            for at in [pos, hull.chunk_pos.load()] {
                let chunk = after.level.get_entity_chunk(at).await;
                assert_eq!(
                    chunk
                        .data
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|tag| tag.get_uuid("UUID") == Some(id))
                        .count(),
                    usize::from(at != pos)
                );
            }
            after.level.shutdown().await;
            world.level.shutdown().await;
        }
        Ok(())
    }

    fn place_diamond(owner: &Player, vehicle: &dyn EntityBase, in_hand: bool) {
        use crate::entity::passive::{abstract_horse::AbstractHorse, donkey::DonkeyEntity};
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let diamond = ItemStack::new(1, &Item::DIAMOND);
        owner.inventory().set_held_item(if in_hand {
            diamond.clone()
        } else {
            ItemStack::EMPTY.clone()
        });
        let cargo: Arc<dyn pumpkin_inventory::Inventory> =
            match vehicle.cast_any().downcast_ref::<DonkeyEntity>() {
                Some(donkey) => donkey.inventory(),
                None => vehicle.get_container_inventory().unwrap(),
            };
        cargo.set_stack(
            0,
            if in_hand {
                ItemStack::EMPTY.clone()
            } else {
                diamond
            },
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dismount_publication_guards_both_sides_of_late_transfers() -> TestResult {
        for (in_hand, replenish) in [(true, false), (false, false), (true, true)] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let id = owner.gameprofile.id;
            let boat = loaded_chest_boat(&world);
            assert!(world.spawn_entity(boat.clone()));
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), owner.clone())
            );
            place_diamond(&owner, boat.as_ref(), in_hand);
            disk.extract_data_and_save_player(&owner)?;
            assert!(boat.get_entity().remove_passenger(owner.entity_id()));
            let rider = owner.clone();
            let hull = boat.clone();
            *disk.vehicles.before_publish.lock().unwrap() = Some(Box::new(move || {
                place_diamond(&rider, hull.as_ref(), !in_hand);
                if replenish {
                    rider
                        .inventory()
                        .set_held_item(pumpkin_data::item_stack::ItemStack::new(
                            1,
                            &pumpkin_data::item::Item::DIAMOND,
                        ));
                }
            }));
            assert!(
                matches!(disk.extract_data_and_save_player(&owner), Err(PlayerDataError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock)
            );
            assert!(disk.load_data(&id)?.unwrap().get("RootVehicle").is_some());
            let rider = owner.clone();
            *disk.vehicles.during_publish.lock().unwrap() = Some(Box::new(move || {
                assert!(rider.inventory().main_inventory.try_write().is_err());
            }));
            disk.extract_data_and_save_player(&owner)?;
            assert!(disk.vehicles.during_publish.lock().unwrap().is_none());
            let primary = disk.load_data(&id)?.unwrap();
            assert!(primary.get("RootVehicle").is_none());
            assert_eq!(
                primary.get_list("Inventory").unwrap().len(),
                usize::from(!in_hand || replenish)
            );
            let (_reader, reopened) = vehicle_world(&folder).await?;
            let chunk = reopened
                .level
                .get_entity_chunk(boat.get_entity().chunk_pos.load())
                .await;
            reopened
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?;
            let cargo = reopened
                .get_entity_by_uuid(boat.get_entity().entity_uuid)
                .ok_or("missing boat")?
                .get_container_inventory()
                .unwrap()
                .get_stack(0);
            assert_eq!(cargo.item_count, u8::from(in_hand));
            reopened.level.shutdown().await;
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn oversized_fallback_rechecks_inventory_after_encoding() -> TestResult {
        for (deposit, late) in [(false, false), (true, false), (true, true)] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let boat = loaded_chest_boat(&world);
            assert!(world.spawn_entity(boat.clone()));
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), owner.clone())
            );
            place_diamond(&owner, boat.as_ref(), deposit);
            let mut data = NbtCompound::new();
            NBTStorage::write_nbt(owner.as_ref(), &mut data);
            oversize_vehicle(&mut data);
            let rider = owner.clone();
            let transfer = move || place_diamond(&rider, boat.as_ref(), !deposit);
            let target = server.clone();
            *disk.vehicles.before_publish.lock().unwrap() = Some(Box::new(move || {
                if late {
                    *target
                        .player_data_storage
                        .vehicles
                        .before_publish
                        .lock()
                        .unwrap() = Some(Box::new(transfer));
                } else {
                    transfer();
                }
            }));
            let save = disk.storage.begin_save(owner.gameprofile.id).unwrap();
            assert!(
                matches!(ServerPlayerData::write_snapshot(&owner,save,data,&disk.vehicles,false), Err(PlayerDataError::Io(error)) if error.kind()==std::io::ErrorKind::WouldBlock)
            );
            assert!(disk.vehicles.before_publish.lock().unwrap().is_none());
            assert!(disk.load_data(&owner.gameprofile.id)?.is_none());
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn destroyed_before_first_fallback_does_not_block_login() -> TestResult {
        use crate::entity::passive::cow::CowEntity;
        for legacy in [true, false] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let id = owner.gameprofile.id;
            let marker = disk.vehicle_marker(&id);
            if legacy {
                std::fs::create_dir(&marker)?;
                assert!(disk.load_data(&id)?.is_none());
            }
            let boat = mount_boat(&owner);
            let cow = CowEntity::new(Entity::new(world.clone(), CENTER, &EntityType::COW));
            assert!(world.spawn_entity(cow.clone()));
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), cow.clone())
            );
            let mut data = NbtCompound::new();
            NBTStorage::write_nbt(owner.as_ref(), &mut data);
            if legacy {
                assert!(world.discard_entity(boat.as_ref()));
                std::fs::remove_dir(marker)?;
            } else {
                oversize_vehicle(&mut data);
                let capture = world.clone();
                *disk.vehicles.before_publish.lock().unwrap() = Some(Box::new(move || {
                    assert!(capture.discard_entity(cow.as_ref()));
                }));
            }
            let save = disk.storage.begin_save(id).unwrap();
            assert!(
                ServerPlayerData::write_snapshot(&owner, save, data, &disk.vehicles, false)
                    .is_err()
            );
            if !legacy {
                assert!(boat.get_entity().remove_passenger(owner.entity_id()));
            }
            disk.extract_data_and_save_player(&owner)?;
            owner.disconnect_and_save(&server).await;
            disk.settle_departure(&server, id).await?;
            assert!(disk.begin_login(id).is_some());
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_autosave_does_not_drop_the_final_on_foot_save() -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let (paused, ready) = tokio::sync::oneshot::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        *disk.vehicles.before_publish.lock().unwrap() = Some(Box::new(move || {
            paused.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
        }));
        let writer = server.clone();
        let rider = owner.clone();
        let autosave = tokio::task::spawn_blocking(move || {
            writer
                .player_data_storage
                .extract_data_and_save_player(&rider)
        });
        ready.await?;
        owner
            .inventory()
            .set_held_item(ItemStack::new(1, &Item::DIAMOND));
        owner.remove().await;
        let writer = server.clone();
        let rider = owner.clone();
        let logout = tokio::task::spawn_blocking(move || {
            writer.player_data_storage.handle_player_leave(&rider)
        });
        tokio::time::sleep(Duration::from_millis(850)).await;
        resume.send(())?;
        autosave.await??;
        logout.await??;
        let saved = disk
            .load_data(&owner.gameprofile.id)?
            .ok_or("lost final save")?;
        assert_eq!(saved.get_list("Inventory").unwrap().len(), 1);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn open_chest_boat_does_not_block_player_saves() -> TestResult {
        check_open_cargo(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn open_donkey_inventory_does_not_block_player_saves() -> TestResult {
        check_open_cargo(true).await
    }

    async fn check_open_cargo(mount: bool) -> TestResult {
        use crate::entity::passive::{abstract_horse::AbstractHorse, donkey::DonkeyEntity};
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_inventory::Inventory;
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        owner.get_entity().set_pos(CENTER);
        let vehicle: Arc<dyn EntityBase> = if mount {
            let donkey = DonkeyEntity::new(Entity::new(world.clone(), CENTER, &EntityType::DONKEY));
            donkey.set_tamed(true);
            donkey.set_chest(true);
            donkey.create_inventory();
            donkey
                .inventory()
                .set_stack(0, ItemStack::new(1, &Item::DIAMOND));
            donkey
        } else {
            loaded_chest_boat(&world)
        };
        assert!(world.spawn_entity(vehicle.clone()));
        let hull = vehicle.get_entity();
        assert!(hull.add_passenger_forced(vehicle.clone(), owner.clone()));
        disk.extract_data_and_save_player(&owner)?;
        assert!(owner.persisted_tree.load_full().is_some());
        if mount {
            vehicle
                .cast_any()
                .downcast_ref::<DonkeyEntity>()
                .unwrap()
                .open_custom_inventory_screen(&owner);
        } else {
            assert!(
                vehicle
                    .cast_any()
                    .downcast_ref::<BoatEntity>()
                    .unwrap()
                    .open_custom_inventory_screen(&owner)
            );
        }
        assert_ne!(
            owner
                .current_screen_handler
                .lock()
                .unwrap()
                .lock()
                .unwrap()
                .sync_id(),
            0
        );
        owner
            .inventory()
            .set_held_item(ItemStack::new(1, &Item::APPLE));
        disk.extract_data_and_save_player(&owner)?;
        let saved = disk.load_data(&owner.gameprofile.id)?.unwrap();
        assert_eq!(saved.get_list("Inventory").unwrap().len(), 1);
        assert!(
            saved
                .get_compound("RootVehicle")
                .and_then(|root| root.get("Entity"))
                .is_none()
        );
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(hull.chunk_pos.load()).await;
        {
            let records = chunk.data.lock().unwrap();
            let mut matching = records
                .iter()
                .filter(|tag| tag.get_uuid("UUID") == Some(hull.entity_uuid));
            assert_eq!(matching.next().unwrap().get_list("Items").unwrap().len(), 1);
            assert!(matching.next().is_none());
        };
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delayed_ender_chest_transfer_cannot_mix_with_live_cargo() -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        for deposit in [false, true] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let boat = loaded_chest_boat(&world);
            assert!(world.spawn_entity(boat.clone()));
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), owner.clone())
            );
            let place = |ender: bool| {
                let diamond = ItemStack::new(1, &Item::DIAMOND);
                owner.ender_chest_inventory.items.write().unwrap()[0] = if ender {
                    diamond.clone()
                } else {
                    ItemStack::EMPTY.clone()
                };
                boat.get_container_inventory().unwrap().set_stack(
                    0,
                    if ender {
                        ItemStack::EMPTY.clone()
                    } else {
                        diamond
                    },
                );
            };
            place(deposit);
            disk.extract_data_and_save_player(&owner)?;
            assert!(boat.get_entity().remove_passenger(owner.entity_id()));
            let save = disk.storage.begin_save(owner.gameprofile.id).unwrap();
            let mut data = NbtCompound::new();
            NBTStorage::write_nbt(owner.as_ref(), &mut data);
            place(!deposit);
            assert!(
                matches!(ServerPlayerData::write_snapshot(&owner,save,data,&disk.vehicles,false), Err(PlayerDataError::Io(error)) if error.kind()==std::io::ErrorKind::WouldBlock)
            );
            disk.extract_data_and_save_player(&owner)?;
            let primary = disk.load_data(&owner.gameprofile.id)?.unwrap();
            assert_eq!(
                primary.get_list("EnderItems").unwrap().len(),
                usize::from(!deposit)
            );
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_on_foot_save_after_handback_refreshes_cargo() -> TestResult {
        for deposit in [false, true] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let id = owner.gameprofile.id;
            let boat = loaded_chest_boat(&world);
            let uuid = boat.get_entity().entity_uuid;
            assert!(world.spawn_entity(boat.clone()));
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), owner.clone())
            );
            place_diamond(&owner, boat.as_ref(), deposit);
            owner.disconnect_and_save(&server).await;
            let (rider, _new_peer) =
                crate::world::vehicle_tests::java_rider_with_uuid(&server, &world, "Owner", id)?;
            rider.read_custom_nbt(&disk.load_data(&id)?.ok_or("missing saved rider")?);
            world.hand_back_vehicle(&rider, disk).await?;
            let live = world
                .get_entity_by_uuid(uuid)
                .ok_or("missing returned boat")?;
            rider.try_restore_vehicle(&live);
            assert!(rider.get_entity().has_vehicle());
            place_diamond(&rider, live.as_ref(), !deposit);
            let pos = live.get_entity().chunk_pos.load();
            assert!(live.get_entity().remove_passenger(rider.entity_id()));
            disk.extract_data_and_save_player(&rider)?;
            let (reader, reopened) = vehicle_world(&folder).await?;
            let primary = reader
                .player_data_storage
                .load_data(&id)?
                .ok_or("missing player")?;
            assert_eq!(
                primary.get_list("Inventory").unwrap().len(),
                usize::from(!deposit)
            );
            let chunk = reopened.level.get_entity_chunk(pos).await;
            let restored = reopened
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?;
            assert_eq!(restored.len(), 1);
            let cargo = reopened
                .get_entity_by_uuid(uuid)
                .ok_or("lost boat")?
                .get_container_inventory()
                .unwrap()
                .get_stack(0);
            assert_eq!(cargo.is_empty(), !deposit);
            if deposit {
                assert_eq!(cargo.item, &pumpkin_data::item::Item::DIAMOND);
                assert_eq!(cargo.item_count, 1);
            }
            reopened.level.shutdown().await;
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_player_publication_retries_checkpointed_cargo() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let id = owner.gameprofile.id;
        let boat = loaded_chest_boat(&world);
        assert!(world.spawn_entity(boat.clone()));
        let hull = boat.get_entity();
        assert!(hull.add_passenger_forced(boat.clone(), owner.clone()));
        let mut data = NbtCompound::new();
        NBTStorage::write_nbt(owner.as_ref(), &mut data);
        oversize_vehicle(&mut data);
        let blocked = disk.storage.get_player_data_path(&id).with_extension("tmp");
        std::fs::create_dir(&blocked)?;
        let save = disk.storage.begin_save(id).unwrap();
        assert!(
            ServerPlayerData::write_snapshot(&owner, save, data, &disk.vehicles, false).is_err()
        );
        std::fs::remove_dir(blocked)?;
        assert!(hull.remove_passenger(owner.entity_id()));
        place_diamond(&owner, boat.as_ref(), true);
        disk.extract_data_and_save_player(&owner)?;
        let (reader, reopened) = vehicle_world(&folder).await?;
        let primary = reader.player_data_storage.load_data(&id)?.unwrap();
        assert_eq!(primary.get_list("Inventory").unwrap().len(), 1);
        let chunk = reopened.level.get_entity_chunk(hull.chunk_pos.load()).await;
        reopened
            .activate_entity_chunk(&chunk)
            .ok_or("already active")?;
        let restored = reopened
            .get_entity_by_uuid(hull.entity_uuid)
            .ok_or("missing boat")?;
        assert!(
            restored
                .get_container_inventory()
                .unwrap()
                .get_stack(0)
                .is_empty()
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[expect(
        clippy::too_many_lines,
        reason = "Exercise all transfer directions against the same staged save"
    )]
    async fn delayed_dismount_inventory_cannot_mix_with_live_cargo() -> TestResult {
        use crate::entity::passive::{abstract_horse::AbstractHorse, donkey::DonkeyEntity};
        #[derive(Clone, Copy, PartialEq)]
        enum Transfer {
            OneWay,
            ReverseBoat,
            ReverseDonkey,
        }
        for (deposit, fallback, transfer) in [
            (false, false, Transfer::OneWay),
            (true, false, Transfer::OneWay),
            (false, true, Transfer::OneWay),
            (true, true, Transfer::OneWay),
            (false, true, Transfer::ReverseBoat),
            (true, true, Transfer::ReverseBoat),
            (false, true, Transfer::ReverseDonkey),
            (true, true, Transfer::ReverseDonkey),
        ] {
            let reverse = transfer != Transfer::OneWay;
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let vehicle: Arc<dyn EntityBase> = if transfer == Transfer::ReverseDonkey {
                let donkey =
                    DonkeyEntity::new(Entity::new(world.clone(), CENTER, &EntityType::DONKEY));
                donkey.set_tamed(true);
                donkey.set_chest(true);
                donkey.create_inventory();
                donkey
            } else {
                loaded_chest_boat(&world)
            };
            assert!(world.spawn_entity(vehicle.clone()));
            assert!(
                vehicle
                    .get_entity()
                    .add_passenger_forced(vehicle.clone(), owner.clone())
            );
            let place = |in_hand| place_diamond(&owner, vehicle.as_ref(), in_hand);
            place(deposit);
            if fallback {
                let mut data = NbtCompound::new();
                NBTStorage::write_nbt(owner.as_ref(), &mut data);
                oversize_vehicle(&mut data);
                world
                    .fail_checkpoint_after_write
                    .store(true, std::sync::atomic::Ordering::Release);
                let save = disk.storage.begin_save(owner.gameprofile.id).unwrap();
                assert!(
                    ServerPlayerData::write_snapshot(&owner, save, data, &disk.vehicles, false)
                        .is_err()
                );
                assert!(
                    !world
                        .fail_checkpoint_after_write
                        .load(std::sync::atomic::Ordering::Acquire)
                );
                assert!(owner.persisted_tree.load_full().is_none());
            } else {
                // The very first save can see an inventory from before a deposit
                // and a cargo snapshot from after it.
                let mut mixed = NbtCompound::new();
                NBTStorage::write_nbt(owner.as_ref(), &mut mixed);
                place(!deposit);
                let mut after = NbtCompound::new();
                NBTStorage::write_nbt(owner.as_ref(), &mut after);
                mixed.put(
                    "RootVehicle",
                    after.child_tags.remove("RootVehicle").unwrap(),
                );
                let first = disk.storage.begin_save(owner.gameprofile.id).unwrap();
                assert!(
                    matches!(ServerPlayerData::write_snapshot(&owner,first,mixed,&disk.vehicles,false), Err(PlayerDataError::Io(error)) if error.kind()==std::io::ErrorKind::WouldBlock)
                );
                assert!(disk.load_data(&owner.gameprofile.id)?.is_none());
                place(deposit);
                disk.extract_data_and_save_player(&owner)?;
            }
            assert!(vehicle.get_entity().remove_passenger(owner.entity_id()));
            let save = disk.storage.begin_save(owner.gameprofile.id).unwrap();
            let mut old = NbtCompound::new();
            NBTStorage::write_nbt(owner.as_ref(), &mut old);
            place(!deposit);
            if reverse {
                let rider = owner.clone();
                let hull = vehicle.clone();
                *world.before_checkpoint_flush.lock().unwrap() = Some(Box::new(move || {
                    place_diamond(&rider, hull.as_ref(), deposit);
                }));
            }
            assert!(
                matches!(ServerPlayerData::write_snapshot(&owner,save,old,&disk.vehicles,false), Err(PlayerDataError::Io(error)) if error.kind()==std::io::ErrorKind::WouldBlock)
            );
            disk.extract_data_and_save_player(&owner)?;
            let primary = disk.load_data(&owner.gameprofile.id)?.unwrap();
            assert!(primary.get("RootVehicle").is_none());
            assert_eq!(
                primary.get_list("Inventory").unwrap().len(),
                usize::from(if reverse { deposit } else { !deposit })
            );
            if transfer == Transfer::ReverseDonkey {
                let (_reader, reopened) = vehicle_world(&folder).await?;
                let chunk = reopened
                    .level
                    .get_entity_chunk(vehicle.get_entity().chunk_pos.load())
                    .await;
                {
                    let records = chunk.data.lock().unwrap();
                    let donkey = records
                        .iter()
                        .find(|tag| tag.get_uuid("UUID") == Some(vehicle.get_entity().entity_uuid))
                        .ok_or("missing donkey")?;
                    assert_eq!(
                        donkey.get_list("Items").unwrap().len(),
                        usize::from(!deposit)
                    );
                };
                reopened.level.shutdown().await;
            }
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn world_save_retires_destroyed_private_cargo_before_restart() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_CHEST_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), owner.clone())
        );
        place_diamond(&owner, boat.as_ref(), false);
        let disk = &server.player_data_storage;
        disk.extract_data_and_save_player(&owner)?;
        let id = owner.gameprofile.id;
        assert!(
            disk.load_data(&id)?
                .unwrap()
                .get_compound("RootVehicle")
                .is_some()
        );
        let area = boat.get_entity().bounding_box.load().expand(3.0, 3.0, 3.0);
        let drops = || world.get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM);
        assert!(world.discard_entity(boat.as_ref()));
        assert!(drops().is_empty());
        disk.fail_next_vehicle_sync();
        world.flush_vehicle_drops();
        assert!(drops().is_empty());
        assert!(!disk.vehicle_released(boat.get_entity().entity_uuid));
        world.save().await?;
        assert_eq!(drops().len(), 1);
        let (reader, reopened) = vehicle_world(&folder).await?;
        assert!(
            reader
                .player_data_storage
                .load_data(&id)?
                .unwrap()
                .get_compound("RootVehicle")
                .is_none()
        );
        let chunk = reopened
            .level
            .get_entity_chunk(boat.get_entity().chunk_pos.load())
            .await;
        assert_eq!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .filter(|record| record.get_compound("Item").is_some())
                .count(),
            1
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn destroyed_vehicle_does_not_return_from_an_older_world_checkpoint() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let hull = boat.get_entity();
        let pos = hull.chunk_pos.load();
        world.save().await?;
        hull.set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
        assert_ne!(hull.chunk_pos.load(), pos);
        server
            .player_data_storage
            .extract_data_and_save_player(&owner)?;
        assert!(hull.remove_passenger(owner.entity_id()));
        assert!(world.discard_entity(boat.as_ref()));
        server
            .player_data_storage
            .extract_data_and_save_player(&owner)?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        let chunk = reopened.level.get_entity_chunk(pos).await;
        assert!(
            chunk
                .data
                .lock()
                .unwrap()
                .iter()
                .all(|record| record.get_uuid("UUID") != Some(hull.entity_uuid))
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn second_rider_checkpoints_the_online_owners_latest_inventory() -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        for withdraw in [true, false] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            activate_origin_chunk(&world);
            let disk = &server.player_data_storage;
            let (first, _first_peer) = java_rider(&server, &world, "First")?;
            let (second, _second_peer) = java_rider(&server, &world, "Second")?;
            let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
                world.clone(),
                CENTER,
                &EntityType::OAK_CHEST_BOAT,
            )));
            assert!(world.spawn_entity(boat.clone()));
            let hull = boat.get_entity();
            assert!(hull.add_passenger_forced(boat.clone(), first.clone()));
            let diamond = ItemStack::new(1, &Item::DIAMOND);
            let place = |aboard: bool| {
                let inventory = boat.get_container_inventory().unwrap();
                inventory.set_stack(
                    0,
                    if aboard {
                        diamond.clone()
                    } else {
                        ItemStack::EMPTY.clone()
                    },
                );
                first.inventory().set_held_item(if aboard {
                    ItemStack::EMPTY.clone()
                } else {
                    diamond.clone()
                });
            };
            place(withdraw);
            disk.extract_data_and_save_player(&first)?;
            assert!(
                disk.load_data(&first.gameprofile.id)?
                    .unwrap()
                    .get_compound("RootVehicle")
                    .unwrap()
                    .get_compound("Entity")
                    .is_some()
            );
            place(!withdraw);
            assert!(hull.remove_passenger(first.entity_id()));
            assert!(hull.add_passenger_forced(boat.clone(), second.clone()));
            disk.extract_data_and_save_player(&second)?;
            let a = disk
                .load_data(&first.gameprofile.id)?
                .ok_or("missing first")?;
            let b = disk
                .load_data(&second.gameprofile.id)?
                .ok_or("missing second")?;
            assert!(a.get("RootVehicle").is_none());
            let cargo = b
                .get_compound("RootVehicle")
                .and_then(|v| v.get_compound("Entity"))
                .and_then(|v| v.get_list("Items"))
                .ok_or("missing cargo")?;
            assert_eq!(cargo.len(), usize::from(!withdraw));
            let items = a.get_list("Inventory").unwrap_or_default();
            assert_eq!(
                items
                    .iter()
                    .filter(|item| item
                        .extract_compound()
                        .and_then(|item| item.get_string("id"))
                        == Some("minecraft:diamond"))
                    .count(),
                usize::from(withdraw)
            );
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dismount_checkpoint_preserves_unrelated_moves_in_both_directions() -> TestResult {
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let disk = &server.player_data_storage;
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let ride = mount_boat(&owner);
        let source = ride.get_entity().chunk_pos.load();
        let other = CENTER.add_raw(16.0, 0.0, 0.0);
        let chunk = world.level.get_entity_chunk(source).await;
        assert!(world.activate_entity_chunk(&chunk).is_some());
        let leaving = loaded_chest_boat(&world);
        assert!(world.spawn_entity(leaving.clone()));
        let entering = loaded_chest_boat(&world);
        entering.get_entity().set_pos(other);
        let remote = entering.get_entity().chunk_pos.load();
        let (import, _peer) = java_rider(&server, &world, "Imported")?;
        let data = imported_boat(entering.as_ref());
        disk.storage
            .save_player_data(&import.gameprofile.id, data.clone())?;
        import.read_custom_nbt(&data);
        world.hand_back_vehicle(&import, disk).await?;
        let entering = world
            .get_entity_by_uuid(entering.get_entity().entity_uuid)
            .ok_or("missing handback")?;
        disk.extract_data_and_save_player(&owner)?;
        world.save().await?;
        leaving.get_entity().set_pos(other);
        entering.get_entity().set_pos(CENTER);
        for boat in [&leaving, &entering] {
            boat.get_container_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(2, &Item::EMERALD));
        }
        assert!(ride.get_entity().remove_passenger(owner.entity_id()));
        disk.extract_data_and_save_player(&owner)?;
        let (_reader, reopened) = vehicle_world(&folder).await?;
        for (pos, expected) in [(source, &leaving), (remote, &entering)] {
            let chunk = reopened.level.get_entity_chunk(pos).await;
            let loaded = reopened
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?;
            let cargo: Vec<_> = loaded
                .iter()
                .filter_map(|entity| {
                    entity
                        .get_container_inventory()
                        .map(|inv| (entity.get_entity().entity_uuid, inv.get_stack(0).item))
                })
                .collect();
            assert_eq!(
                cargo,
                vec![(expected.get_entity().entity_uuid, &Item::DIAMOND)]
            );
        }
        assert!(
            reopened
                .get_entity_by_uuid(ride.get_entity().entity_uuid)
                .is_some()
        );
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mounted_world_checkpoint_survives_player_only_dismount_save() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let hull = boat.get_entity();
        let pos = hull.chunk_pos.load();
        let disk = &server.player_data_storage;
        disk.extract_data_and_save_player(&owner)?;
        world.save().await?;
        for dismounted in [false, true] {
            if dismounted {
                assert!(hull.remove_passenger(owner.entity_id()));
                disk.extract_data_and_save_player(&owner)?;
            }
            let saved = disk
                .load_data(&owner.gameprofile.id)?
                .ok_or("missing player")?;
            assert_eq!(saved.get_compound("RootVehicle").is_none(), dismounted);
            let (_reader, reopened) = vehicle_world(&folder).await?;
            let chunk = reopened.level.get_entity_chunk(pos).await;
            let records = chunk.data.lock().unwrap().clone();
            assert_eq!(
                records
                    .iter()
                    .filter(|record| record.get_uuid("UUID") == Some(hull.entity_uuid))
                    .count(),
                usize::from(dismounted)
            );
            assert_eq!(
                saved
                    .get_compound("RootVehicle")
                    .and_then(|v| v.get_compound("Entity"))
                    .is_some(),
                !dismounted
            );
            reopened.level.shutdown().await;
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejected_old_chunk_is_retired_after_handback_in_either_order() -> TestResult {
        use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
        for login_first in [true, false] {
            let folder = tempdir()?;
            let (server, world) = vehicle_world(&folder).await?;
            let (owner, _peer) = java_rider(&server, &world, "Owner")?;
            let boat = loaded_chest_boat(&world);
            let id = boat.get_entity().entity_uuid;
            let source = boat.get_entity().chunk_pos.load();
            assert!(world.spawn_entity(boat.clone()));
            world.save().await?;
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), owner.clone())
            );
            boat.get_entity().set_pos(CENTER.add_raw(16.0, 0.0, 0.0));
            let target = boat.get_entity().chunk_pos.load();
            server
                .player_data_storage
                .extract_data_and_save_player(&owner)?;
            world.level.shutdown().await;
            let (reader, reopened) = vehicle_world(&folder).await?;
            let disk = &reader.player_data_storage;
            let player_id = owner.gameprofile.id;
            let saved = disk.load_data(&player_id)?.ok_or("missing private tree")?;
            let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
                &reader, &reopened, "Owner", player_id,
            )?;
            rider.read_custom_nbt(&saved);
            if !login_first {
                let other = tokio::task::spawn_blocking({
                    let reader = reader.clone();
                    move || {
                        reader.try_create_world_with_seed(
                            "other".into(),
                            Dimension::THE_NETHER,
                            Some(12),
                        )
                    }
                })
                .await??;
                let tree = saved
                    .get_compound("RootVehicle")
                    .and_then(|root| root.get_compound("Entity"))
                    .ok_or("missing tree")?;
                other
                    .level
                    .checkpoint_vehicle(target, |records| records.push(tree.clone()))
                    .await?;
                let chunk = other.level.get_entity_chunk(target).await;
                assert!(
                    other
                        .activate_entity_chunk(&chunk)
                        .ok_or("active")?
                        .is_empty()
                );
                reader.unload_world("other").await?;
                assert_eq!(disk.load_data(&player_id)?.as_ref(), Some(&saved));
            }
            if login_first {
                reopened.hand_back_vehicle(&rider, disk).await?;
            }
            let old = reopened.level.get_entity_chunk(source).await;
            assert!(
                reopened
                    .activate_entity_chunk(&old)
                    .ok_or("active")?
                    .is_empty()
            );
            if !login_first {
                reopened.hand_back_vehicle(&rider, disk).await?;
            }
            let live = reopened.get_entity_by_uuid(id).ok_or("missing live boat")?;
            live.get_container_inventory()
                .unwrap()
                .set_stack(0, ItemStack::new(2, &Item::EMERALD));
            reopened.shutdown().await?;
            let (_next, after) = vehicle_world(&folder).await?;
            let old = after.level.get_entity_chunk(source).await;
            assert!(
                after
                    .activate_entity_chunk(&old)
                    .ok_or("active")?
                    .is_empty()
            );
            let new = after.level.get_entity_chunk(target).await;
            let restored = after.activate_entity_chunk(&new).ok_or("active")?;
            assert_eq!(restored.len(), 1);
            assert_eq!(restored[0].get_entity().entity_uuid, id);
            let cargo = restored[0].get_container_inventory().unwrap().get_stack(0);
            assert_eq!(cargo.item, &Item::EMERALD);
            assert_eq!(cargo.item_count, 2);
            after.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn committed_player_vehicle_wins_chunk_first_restart_and_returns_once() -> TestResult {
        let folder = tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        activate_origin_chunk(&world);
        let (owner, _peer) = java_rider(&server, &world, "Owner")?;
        let boat = mount_boat(&owner);
        let hull = boat.get_entity();
        let pos = hull.chunk_pos.load();
        world.save().await?;
        owner.remove().await;
        server.player_data_storage.handle_player_leave(&owner)?;
        assert!(hull.is_removed());
        let (reader, reopened) = vehicle_world(&folder).await?;
        let disk = &reader.player_data_storage;
        let chunk = reopened.level.get_entity_chunk(pos).await;
        assert!(
            reopened
                .activate_entity_chunk(&chunk)
                .ok_or("already active")?
                .is_empty()
        );
        let saved = disk
            .load_data(&owner.gameprofile.id)?
            .ok_or("missing player")?;
        let (rider, _peer) = crate::world::vehicle_tests::java_rider_with_uuid(
            &reader,
            &reopened,
            "Owner",
            owner.gameprofile.id,
        )?;
        rider.read_custom_nbt(&saved);
        let blocked = disk
            .storage
            .get_player_data_path(&owner.gameprofile.id)
            .with_extension("tmp");
        std::fs::create_dir(&blocked)?;
        assert!(reopened.hand_back_vehicle(&rider, disk).await.is_err());
        assert!(reopened.get_entity_by_uuid(hull.entity_uuid).is_none());
        assert_eq!(
            disk.load_data(&owner.gameprofile.id)?.as_ref(),
            Some(&saved)
        );
        std::fs::remove_dir(blocked)?;
        reopened.hand_back_vehicle(&rider, disk).await?;
        let live = reopened.entities.load_full();
        let [restored] = live.as_slice() else {
            return Err("expected one restored vehicle".into());
        };
        assert_eq!(restored.get_entity().entity_uuid, hull.entity_uuid);
        rider.try_restore_vehicle(restored);
        assert!(rider.get_entity().has_vehicle());
        assert!(
            disk.load_data(&owner.gameprofile.id)?
                .and_then(|saved| saved.get_compound("RootVehicle").cloned())
                .is_some_and(|root| root.get("Entity").is_none())
        );
        let (_next, checkpoint) = vehicle_world(&folder).await?;
        let stored = checkpoint.level.get_entity_chunk(pos).await;
        assert_eq!(
            stored
                .data
                .lock()
                .unwrap()
                .iter()
                .filter(|record| record.get_uuid("UUID") == Some(hull.entity_uuid))
                .count(),
            1
        );
        checkpoint.level.shutdown().await;
        reopened.level.shutdown().await;
        world.level.shutdown().await;
        Ok(())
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
        assert!(server.add_player(client, profile, None).await.is_none());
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
        // A rejected write leaves the previous coherent generation intact.
        assert_eq!(disk.load_data(&id)?, Some(saved.clone()));
        assert!(!ServerPlayerData::write_snapshot(
            &owner,
            delayed,
            autosave,
            &disk.vehicles,
            false
        )?);
        assert!(disk.unsettled.contains_key(&id));
        let reopened = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        assert_eq!(reopened.load_data(&id)?, Some(saved));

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
    async fn failed_vehicle_correction_retries_after_world_checkpoint() -> TestResult {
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
            disk.handle_player_leave(&owner),
            Err(PlayerDataError::Io(_))
        ));
        std::fs::remove_dir(temp)?;
        assert!(hull.has_passenger(other.entity_id()));
        assert_eq!(disk.load_data(&id)?, Some(saved.clone()));
        assert!(!ServerPlayerData::write_snapshot(
            &owner,
            delayed,
            autosave,
            &disk.vehicles,
            false
        )?);
        disk.settle_departure(&server, id).await?;
        let mut corrected_player = saved;
        corrected_player.child_tags.remove("RootVehicle");
        assert_eq!(disk.load_data(&id)?, Some(corrected_player.clone()));
        let reopened = ServerPlayerData::new(folder.path().join("players"), Duration::ZERO, true);
        assert_eq!(reopened.load_data(&id)?, Some(corrected_player.clone()));

        let next = disk.storage.begin_save(id).ok_or("missing new save")?;
        let mut new_attachment = NbtCompound::new();
        new_attachment.put_uuid("Attach", Uuid::new_v4());
        let mut replacement_player = corrected_player;
        replacement_player.put_compound("RootVehicle", new_attachment);
        assert!(ServerPlayerData::write_snapshot(
            &owner,
            next,
            replacement_player.clone(),
            &disk.vehicles,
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
