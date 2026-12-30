//! Track each generated mob's last saved chunk until the mob unloads.
//! If it dies or moves again before that chunk activates, its old record
//! must disappear before the chunk can spawn it again.

use super::{
    DormantUpdate, EntitySnapshots, World, merge_dormant_records, saved_chunk_pos, saving_vehicle,
};
use crate::entity::{EntityBase, PassengerTree, r#type::self_and_passengers};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_world::{
    chunk::io::Dirtiable,
    chunk_system::ChunkPos,
    level::{EntityMove, Level, SyncEntityChunk},
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{
    collections::hash_map::Entry,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

struct StoredSpawn {
    chunk: ChunkPos,
    entity: Weak<dyn EntityBase>,
}

impl StoredSpawn {
    fn current(&self) -> Option<Arc<dyn EntityBase>> {
        let mut entity = self.entity.upgrade()?;
        if entity.get_entity().is_removed() {
            return None;
        }
        while let Some(vehicle) = saving_vehicle(entity.as_ref()) {
            entity = vehicle;
        }
        Some(entity)
    }
}

#[derive(Default)]
struct SpawnIndex {
    // Ordinary entities can join a generated tree after their last save.
    // These are candidate origins only. Confirm the UUID under the chunk guard.
    ordinary: FxHashMap<Uuid, StoredSpawn>,
    stored: FxHashMap<Uuid, StoredSpawn>,
    // Activation must see both copies even while a failed transfer is retrying.
    arrivals: FxHashMap<Uuid, StoredSpawn>,
}

impl SpawnIndex {
    // Separate records can become one vehicle tree between saves. Its root
    // may already be outside the unload set when the source is captured.
    fn track_mounted_origins(&mut self, selected: impl Fn(ChunkPos) -> bool) {
        let Self {
            ordinary, stored, ..
        } = self;
        ordinary.retain(|id, spawn| {
            if selected(spawn.chunk)
                && spawn
                    .current()
                    .is_some_and(|root| root.get_entity().has_passengers())
            {
                stored.entry(*id).or_insert_with(|| StoredSpawn {
                    chunk: spawn.chunk,
                    entity: spawn.entity.clone(),
                });
                return false;
            }
            true
        });
    }

    // A deferred member can dismount or disappear before the next save.
    // Keep its exact instance in the move index until its old copy is retired.
    fn retain_origin(&mut self, pos: ChunkPos, entity: &Arc<dyn EntityBase>) -> bool {
        let id = entity.get_entity().entity_uuid;
        if let Entry::Vacant(slot) = self.stored.entry(id)
            && let Entry::Occupied(previous) = self.ordinary.entry(id)
            && previous.get().chunk != pos
            && previous.get().entity.ptr_eq(&Arc::downgrade(entity))
        {
            slot.insert(previous.remove());
            return true;
        }
        false
    }

    // A rider can dismount between capture and move selection, or mount
    // between move selection and unload. Keep the old source indexed until
    // a new pass journals it, even if the member now travels independently.
    fn retain_tree_origins(
        &mut self,
        groups: &EntitySnapshots,
        include: impl Fn(ChunkPos, Uuid) -> bool,
    ) -> bool {
        let mut retry = false;
        for (&pos, trees) in groups {
            for (tree, record) in trees {
                if record.get_list("Passengers").is_none() {
                    continue;
                }
                tree.visit_entities(&mut |entity| {
                    if include(pos, entity.get_entity().entity_uuid) {
                        retry |= self.retain_origin(pos, entity);
                    }
                });
            }
        }
        retry
    }
}

#[derive(Default)]
pub(super) struct GeneratedSpawns {
    index: Arc<Mutex<SpawnIndex>>,
    // A cancelled save can leave a transfer finishing in a tracked level task.
    transfer: Arc<tokio::sync::Mutex<PendingTransfer>>,
}

struct Move {
    verify_origin: bool,
    uuid: Uuid,
    origin: ChunkPos,
    destination: Option<(ChunkPos, Arc<dyn EntityBase>)>,
}

#[derive(Default)]
struct PendingTransfer {
    destinations: FxHashSet<ChunkPos>,
    departures: FxHashMap<ChunkPos, FxHashSet<Uuid>>,
}

impl GeneratedSpawns {
    pub(super) fn remember_loaded(&self, pos: ChunkPos, entities: &[Arc<dyn EntityBase>]) {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entity in entities {
            index.ordinary.insert(
                entity.get_entity().entity_uuid,
                StoredSpawn {
                    chunk: pos,
                    entity: Arc::downgrade(entity),
                },
            );
        }
    }

    pub(super) fn track(&self, pos: ChunkPos, entities: &[Arc<dyn EntityBase>]) {
        let stored = &mut self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stored;
        for entity in entities {
            stored.insert(
                entity.get_entity().entity_uuid,
                StoredSpawn {
                    chunk: pos,
                    entity: Arc::downgrade(entity),
                },
            );
        }
    }

    // A transfer can sample a temporary destination even when the mob
    // returns to its selected chunk before the transfer finishes.
    fn destinations_match(
        &self,
        groups: &EntitySnapshots,
        captured: &FxHashMap<Uuid, ChunkPos>,
        blocked: &FxHashSet<Uuid>,
        player_owned: &FxHashMap<Uuid, ChunkPos>,
    ) -> bool {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.retain_tree_origins(groups, |_, id| !blocked.contains(&id)) {
            return false;
        }
        // A transfer can add a rider after capture and retire its only
        // earlier copy. Never replace that destination with a stale tree.
        if index.stored.iter().any(|(id, spawn)| {
            groups.contains_key(&spawn.chunk)
                && !blocked.contains(id)
                && player_owned.get(id) != Some(&spawn.chunk)
                && captured.get(id) != Some(&spawn.chunk)
        }) {
            return false;
        }
        captured.iter().all(|(id, pos)| {
            blocked.contains(id) || index.stored.get(id).is_none_or(|spawn| spawn.chunk == *pos)
        })
    }

    // A vehicle and its riders share one durable record. Keep tracking
    // each member after dismount so discards retire its last saved copy.
    pub(super) fn track_saved_trees(
        &self,
        groups: &EntitySnapshots,
        captured: &FxHashMap<Uuid, ChunkPos>,
        refused: &FxHashSet<ChunkPos>,
    ) {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .ordinary
            .retain(|_, spawn| spawn.entity.strong_count() != 0);
        for (&pos, trees) in groups {
            if refused.contains(&pos) {
                continue;
            }
            for (tree, record) in trees {
                // Use the original tree even when protection splits the record.
                let tracked = record.get_list("Passengers").is_some();
                // A new rider can join after the initial registry selection.
                // Index the exact instances represented by the persisted tree.
                tree.visit_entities(&mut |entity| {
                    let id = entity.get_entity().entity_uuid;
                    if captured.get(&id) != Some(&pos) || index.stored.contains_key(&id) {
                        return;
                    }
                    let spawn = StoredSpawn {
                        chunk: pos,
                        entity: Arc::downgrade(entity),
                    };
                    if tracked {
                        index.ordinary.remove(&id);
                        index.stored.insert(id, spawn);
                    } else {
                        index.ordinary.insert(id, spawn);
                    }
                });
            }
        }
    }

    pub(super) fn exclude_arrivals(&self, pos: ChunkPos, records: &mut Vec<NbtCompound>) {
        let index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !index.arrivals.is_empty() || !index.stored.is_empty() {
            EntityMove::remove_from(records, |id| {
                index
                    .arrivals
                    .get(&id)
                    .is_some_and(|spawn| spawn.chunk == pos)
                    || index
                        .stored
                        .get(&id)
                        .is_some_and(|spawn| spawn.chunk == pos)
            });
        }
    }

    pub(super) fn forget_unloaded(&self, unloaded: &FxHashSet<ChunkPos>) {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index
            .stored
            .retain(|_, spawn| !unloaded.contains(&spawn.chunk));
        index
            .ordinary
            .retain(|_, spawn| !unloaded.contains(&spawn.chunk));
    }

    fn origins(&self, blocked: &FxHashSet<Uuid>) -> FxHashSet<ChunkPos> {
        let index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        blocked
            .iter()
            .filter_map(|id| {
                index
                    .stored
                    .get(id)
                    .or_else(|| index.ordinary.get(id))
                    .map(|spawn| spawn.chunk)
            })
            .collect()
    }

    // A protected vehicle cannot carry a replacement passenger across
    // chunks. Defer that move too, keeping the previous source authoritative.
    fn protect_incoming_riders(&self, groups: &EntitySnapshots, blocked: &mut FxHashSet<Uuid>) {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (&pos, trees) in groups {
            for (tree, record) in trees {
                if record.get_list("Passengers").is_none() {
                    continue;
                }
                let mut protected = false;
                tree.visit_uuids(&mut |id| protected |= blocked.contains(&id));
                if !protected {
                    continue;
                }
                tree.visit_entities(&mut |entity| {
                    let id = entity.get_entity().entity_uuid;
                    index.retain_origin(pos, entity);
                    if let Some(previous) = index.stored.get(&id)
                        && previous.chunk != pos
                        && previous.entity.ptr_eq(&Arc::downgrade(entity))
                    {
                        blocked.insert(id);
                    }
                });
            }
        }
    }

    /// Check the positions captured for detachment. An entity may have
    /// crossed a chunk boundary while the previous records were saving.
    pub(super) fn can_detach(
        &self,
        groups: &EntitySnapshots,
        chunks: &FxHashSet<ChunkPos>,
        selected: &[(ChunkPos, Arc<dyn EntityBase>)],
    ) -> bool {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Recheck under the riding lock in case boarding raced move selection.
        index.track_mounted_origins(|pos| chunks.contains(&pos));
        if index.retain_tree_origins(groups, |pos, _| chunks.contains(&pos)) {
            return false;
        }
        let stored = &index.stored;
        if stored.is_empty() {
            return true;
        }
        let mut remaining = stored
            .values()
            .filter(|spawn| chunks.contains(&spawn.chunk))
            .count();
        for (pos, entity) in selected {
            if let Some(spawn) = stored.get(&entity.get_entity().entity_uuid) {
                if spawn.chunk != *pos || !spawn.entity.ptr_eq(&Arc::downgrade(entity)) {
                    return false;
                }
                remaining -= 1;
            }
        }
        remaining == 0
    }

    fn moves(&self, chunks: &FxHashMap<ChunkPos, SyncEntityChunk>, all: bool) -> Vec<Move> {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.track_mounted_origins(|pos| all || chunks.contains_key(&pos));
        let mut moves = Vec::new();
        let mut vehicles = FxHashSet::default();
        for (&uuid, spawn) in &index.stored {
            let Some(root) = spawn.current() else {
                if all || chunks.contains_key(&spawn.chunk) {
                    moves.push(Move {
                        verify_origin: false,
                        uuid,
                        origin: spawn.chunk,
                        destination: None,
                    });
                }
                continue;
            };
            let base = root.get_entity();
            let pos = base.chunk_pos.load();
            if !base.has_passengers() {
                if pos != spawn.chunk
                    && (all || chunks.contains_key(&spawn.chunk) || chunks.contains_key(&pos))
                {
                    moves.push(Move {
                        verify_origin: false,
                        uuid,
                        origin: spawn.chunk,
                        destination: Some((pos, root)),
                    });
                }
                continue;
            }
            if !vehicles.insert(base.entity_uuid) {
                continue;
            }
            // Even a stationary generated rider can bring an ordinary vehicle
            // from another chunk. Select and protect all origins as a unit.
            let start = moves.len();
            let mut selected = all || chunks.contains_key(&pos);
            for member in self_and_passengers(&root) {
                let id = member.get_entity().entity_uuid;
                let tracked = index.stored.get(&id);
                let Some(other) = tracked.or_else(|| index.ordinary.get(&id)) else {
                    continue;
                };
                if !other.entity.ptr_eq(&Arc::downgrade(&member)) {
                    continue;
                }
                selected |= chunks.contains_key(&other.chunk);
                if other.chunk != pos {
                    moves.push(Move {
                        verify_origin: tracked.is_none(),
                        uuid: id,
                        origin: other.chunk,
                        destination: Some((pos, root.clone())),
                    });
                }
            }
            if !selected {
                moves.truncate(start);
            }
        }
        moves
    }

    #[cfg(test)]
    pub(super) async fn interrupt_after_arrival(
        &self,
        level: &Level,
        origin: ChunkPos,
        destination: ChunkPos,
        after_selection: impl FnOnce(),
    ) -> Result<(), String> {
        let moves = self.moves(&FxHashMap::default(), true);
        let (chunks, _guards) = load_endpoints(
            level,
            &FxHashMap::default(),
            [origin, destination]
                .into_iter()
                .chain(moves.iter().map(|movement| movement.origin)),
        )
        .await?;
        after_selection();
        let pending =
            stage_moves(level, &chunks, &moves, &self.index, &FxHashSet::default()).await?;
        assert!(pending.destinations.contains(&destination));
        level
            .sync_entity_chunks(&[(destination, chunks[&destination].clone())])
            .await
            .map_err(|err| err.to_string())
    }

    pub(super) async fn sync(
        &self,
        level: &Arc<Level>,
        chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
        guards: Arc<[OwnedMutexGuard<()>]>,
        all: bool,
        blocked: &FxHashSet<Uuid>,
    ) -> Result<(), String> {
        let mut transfer = self.transfer.clone().lock_owned().await;
        if !transfer.departures.is_empty() {
            let positions = transfer
                .departures
                .keys()
                .chain(&transfer.destinations)
                .copied();
            let (endpoints, extra_guards) = load_endpoints(level, chunks, positions).await?;
            let index = self.index.clone();
            let owner = level.clone();
            let retry_guards = guards.clone();
            transfer = level
                .spawn_task(async move {
                    let _guards = (retry_guards, extra_guards);
                    finish_transfer(&owner, &endpoints, &mut transfer, &index).await?;
                    Ok::<_, String>(transfer)
                })
                .ok_or("No runtime for generated entity transfer")?
                .await
                .map_err(|err| err.to_string())??;
        }
        let mut moves = self.moves(chunks, all);
        moves.retain(|movement| {
            !blocked.contains(&movement.uuid)
                && movement
                    .destination
                    .as_ref()
                    .is_none_or(|(_, entity)| !blocked.contains(&entity.get_entity().entity_uuid))
        });
        if moves.is_empty() {
            return level
                .sync_generated_entities(chunks.values())
                .await
                .map_err(|err| err.to_string());
        }
        let positions = moves.iter().flat_map(|movement| {
            std::iter::once(movement.origin)
                .chain(movement.destination.as_ref().map(|(pos, _)| *pos))
        });
        let (endpoints, extra_guards) = load_endpoints(level, chunks, positions).await?;
        // The origin may still be live when the destination unloads first.
        level
            .sync_generated_entities(
                chunks.values().chain(
                    endpoints
                        .iter()
                        .filter_map(|(pos, chunk)| (!chunks.contains_key(pos)).then_some(chunk)),
                ),
            )
            .await
            .map_err(|err| err.to_string())?;
        let index = self.index.clone();
        let owner = level.clone();
        let blocked = blocked.clone();
        let task = level
            .spawn_task(async move {
                let _guards = (guards, extra_guards);
                *transfer = stage_moves(&owner, &endpoints, &moves, &index, &blocked).await?;
                finish_transfer(&owner, &endpoints, &mut transfer, &index).await
            })
            .ok_or("No runtime for generated entity transfer")?;
        task.await.map_err(|err| err.to_string())?
    }
}

type TransferEndpoints = (
    FxHashMap<ChunkPos, SyncEntityChunk>,
    Vec<OwnedMutexGuard<()>>,
);

async fn load_endpoints(
    level: &Level,
    chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
    positions: impl Iterator<Item = ChunkPos>,
) -> Result<TransferEndpoints, String> {
    let mut endpoints = FxHashMap::default();
    let mut extra_guards = Vec::new();
    for pos in positions {
        if endpoints.contains_key(&pos) {
            continue;
        }
        let chunk = if let Some(chunk) = chunks.get(&pos) {
            chunk.clone()
        } else {
            let chunk = level
                .load_entity_chunk(pos)
                .await
                .map_err(|err| format!("Cannot transfer generated entities at {pos:?}: {err}"))?;
            extra_guards.push(
                chunk
                    .activation_lock
                    .clone()
                    .try_lock_owned()
                    .map_err(|_| format!("Entity chunk {pos:?} is being activated"))?,
            );
            if level.read_entity_chunk_sync(&pos, |current| Arc::ptr_eq(current, &chunk))
                != Some(true)
            {
                return Err(format!("Entity chunk {pos:?} changed during save"));
            }
            chunk
        };
        endpoints.insert(pos, chunk);
    }
    Ok((endpoints, extra_guards))
}

#[derive(Default)]
struct TransferBatch {
    records: FxHashMap<Uuid, (ChunkPos, NbtCompound)>,
    incoming: FxHashMap<Uuid, StoredSpawn>,
    pending: PendingTransfer,
    journal: Vec<EntityMove>,
    // Includes ordinary origins checked under the activation guard where
    // the previous record was already absent.
    checked_origins: FxHashSet<(Uuid, ChunkPos)>,
}

impl TransferBatch {
    fn capture(
        &mut self,
        entity: &Arc<dyn EntityBase>,
        pos: ChunkPos,
        transaction: Uuid,
        blocked: &FxHashSet<Uuid>,
    ) -> Result<(), String> {
        let root = entity.get_entity().entity_uuid;
        if let Some((destination, _)) = self.records.get(&root) {
            return if *destination == pos {
                Ok(())
            } else {
                Err("Vehicle has conflicting transfer destinations".into())
            };
        }
        let tree = {
            let world = entity.get_entity().world.load_full();
            let _guard = world
                .riding_link_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            PassengerTree::capture(entity.clone())
        };
        let mut record = tree.serialize();
        if !tree.matches(&record)
            || super::serialized_chunk(&record) != Some(pos)
            || entity.get_entity().chunk_pos.load() != pos
            || entity.get_entity().is_removed()
        {
            return Err("Incomplete generated vehicle snapshot".into());
        }
        let mut conflict = false;
        tree.visit_entities(&mut |member| {
            let id = member.get_entity().entity_uuid;
            if blocked.contains(&id) || self.incoming.contains_key(&id) {
                conflict = true;
                return;
            }
            self.incoming.insert(
                id,
                StoredSpawn {
                    chunk: pos,
                    entity: Arc::downgrade(member),
                },
            );
        });
        if conflict {
            return Err("Conflicting generated vehicle membership".into());
        }
        record.put_uuid("PumpkinMove", transaction);
        self.records.insert(root, (pos, record));
        Ok(())
    }

    fn add(
        &mut self,
        chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
        movement: &Move,
        transaction: Uuid,
        blocked: &FxHashSet<Uuid>,
    ) -> Result<(), String> {
        let origin = movement.origin;
        let Some((pos, entity)) = &movement.destination else {
            self.pending
                .departures
                .entry(origin)
                .or_default()
                .insert(movement.uuid);
            return Ok(());
        };
        self.capture(entity, *pos, transaction, blocked)?;
        let root = entity.get_entity().entity_uuid;
        let (_, record) = &self.records[&root];
        if !EntityMove::contains(record, movement.uuid) {
            return Err("Generated entity changed vehicles during transfer".into());
        }

        // A newly mounted rider may be the only indexed member. Also retire
        // ordinary members that actually have a prior copy in this origin.
        let mut ids = Vec::new();
        crate::data::player_server::vehicle_ids(record, &mut ids);
        let source = chunks[&origin]
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.checked_origins.insert((movement.uuid, origin));
        let departures = self.pending.departures.entry(origin).or_default();
        for uuid in ids {
            if ((!movement.verify_origin && uuid == movement.uuid)
                || source.iter().any(|old| EntityMove::contains(old, uuid)))
                && departures.insert(uuid)
            {
                self.checked_origins.insert((uuid, origin));
                self.journal.push(EntityMove {
                    origin: [origin.x, origin.y],
                    destination: [pos.x, pos.y],
                    uuid,
                    root,
                    transaction,
                });
            }
        }
        Ok(())
    }

    // Loading endpoints yields to riding commits. A new member from an
    // unguarded chunk must wait for a fresh selection before publication.
    fn covers_origins(&self, index: &SpawnIndex) -> bool {
        self.incoming.iter().all(|(id, arrival)| {
            let Some(previous) = index.stored.get(id).or_else(|| index.ordinary.get(id)) else {
                return true;
            };
            !previous.entity.ptr_eq(&arrival.entity)
                || previous.chunk == arrival.chunk
                || self.checked_origins.contains(&(*id, previous.chunk))
        })
    }
}

async fn stage_moves(
    level: &Level,
    chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
    moves: &[Move],
    index: &Mutex<SpawnIndex>,
    blocked: &FxHashSet<Uuid>,
) -> Result<PendingTransfer, String> {
    let transaction = Uuid::new_v4();
    let mut batch = TransferBatch::default();
    for movement in moves {
        batch.add(chunks, movement, transaction, blocked)?;
    }
    if !batch.covers_origins(
        &index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    ) {
        return Err("Passenger origins changed during transfer".into());
    }
    let TransferBatch {
        records,
        incoming,
        mut pending,
        journal,
        ..
    } = batch;
    let mut arrivals = FxHashMap::<_, Vec<_>>::default();
    for (pos, record) in records.into_values() {
        arrivals.entry(pos).or_default().push(record);
    }

    if !journal.is_empty() {
        level
            .record_entity_moves(journal)
            .await
            .map_err(|err| err.to_string())?;
        for (pos, records) in arrivals {
            let chunk = &chunks[&pos];
            let mut data = chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            merge_dormant_records(&mut data, records, DormantUpdate::Arrival);
            chunk.mark_dirty(true);
            pending.destinations.insert(pos);
        }
        index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .arrivals = incoming;
    }
    Ok(pending)
}

// Failed writes leave their staged records in the chunk cache. Retry the
// same transfer before taking new positions or replacing its journal.
async fn finish_transfer(
    level: &Level,
    chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
    pending: &mut PendingTransfer,
    index: &Mutex<SpawnIndex>,
) -> Result<(), String> {
    if !pending.destinations.is_empty() {
        let destinations: Vec<_> = pending
            .destinations
            .iter()
            .map(|&pos| (pos, chunks[&pos].clone()))
            .collect();
        level
            .sync_entity_chunks(&destinations)
            .await
            .map_err(|err| err.to_string())?;
        pending.destinations.clear();
    }

    let mut origins = Vec::new();
    for (&pos, ids) in &pending.departures {
        let chunk = &chunks[&pos];
        let mut records = chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        EntityMove::remove_departures(&mut records, ids);
        chunk.mark_dirty(true);
        origins.push((pos, chunk.clone()));
    }
    level
        .sync_entity_chunks(&origins)
        .await
        .map_err(|err| err.to_string())?;
    if !index
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .arrivals
        .is_empty()
    {
        level
            .finish_entity_moves()
            .await
            .map_err(|err| err.to_string())?;
    }
    let completed = std::mem::take(pending);
    let mut index = index
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for id in completed.departures.into_values().flatten() {
        index.stored.remove(&id);
    }
    let arrivals = std::mem::take(&mut index.arrivals);
    for id in arrivals.keys() {
        index.ordinary.remove(id);
    }
    index.stored.extend(arrivals);
    Ok(())
}

// A dismounted passenger's last copy may be several vehicles deep. Keep
// every vehicle above it until the destination can accept that passenger.
fn protect_vehicle(record: &NbtCompound, blocked: &mut FxHashSet<Uuid>) -> bool {
    let mut protected = false;
    for rider in record
        .get_list("Passengers")
        .unwrap_or_default()
        .iter()
        .filter_map(NbtTag::extract_compound)
    {
        protected |= protect_vehicle(rider, blocked);
    }
    if let Some(id) = record.get_uuid("UUID") {
        if !protected {
            return blocked.contains(&id);
        }
        blocked.insert(id);
    }
    protected
}

fn protect_blocked_vehicles(
    spawns: &GeneratedSpawns,
    groups: &EntitySnapshots,
    chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
    blocked: &mut FxHashSet<Uuid>,
    records: &mut FxHashMap<ChunkPos, Vec<NbtCompound>>,
) -> FxHashSet<Uuid> {
    if blocked.is_empty() {
        return FxHashSet::default();
    }
    // A newly protected rider may itself have a former vehicle.
    loop {
        let before = blocked.len();
        for chunk in chunks.values() {
            let data = chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for record in data.iter() {
                protect_vehicle(record, blocked);
            }
        }
        spawns.protect_incoming_riders(groups, blocked);
        if before == blocked.len() {
            break;
        }
    }
    // Restoring an older vehicle must not discard its new passengers.
    // Keep unblocked subtrees as standalone records until the next save.
    let mut refreshed = Vec::new();
    for (&pos, trees) in groups {
        records.insert(
            pos,
            trees.iter().map(|(_, record)| record.clone()).collect(),
        );
    }
    for fresh in records.values_mut() {
        EntityMove::remove_departures(fresh, blocked);
        for record in fresh {
            crate::data::player_server::vehicle_ids(record, &mut refreshed);
        }
    }
    refreshed.into_iter().collect()
}

async fn load_snapshot_chunks(
    level: &Level,
    positions: impl Iterator<Item = ChunkPos>,
    chunks: &mut FxHashMap<ChunkPos, SyncEntityChunk>,
    blocked: &mut FxHashSet<ChunkPos>,
    errors: &mut Vec<String>,
) {
    for pos in positions {
        if !blocked.contains(&pos)
            && let Entry::Vacant(entry) = chunks.entry(pos)
        {
            match level.load_entity_chunk(pos).await {
                Ok(chunk) => {
                    entry.insert(chunk);
                }
                Err(err) => {
                    blocked.insert(pos);
                    errors.push(format!("{pos:?}: {err}"));
                }
            }
        }
    }
}

fn preserve_blocked_records(
    chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
    blocked_chunks: &FxHashSet<ChunkPos>,
    blocked: &FxHashSet<Uuid>,
    refreshed: &FxHashSet<Uuid>,
    records: &mut FxHashMap<ChunkPos, Vec<NbtCompound>>,
) {
    for (pos, chunk) in chunks {
        if blocked_chunks.contains(pos) {
            continue;
        }
        let mut preserved = chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|record| {
                record
                    .get_uuid("UUID")
                    .is_some_and(|id| blocked.contains(&id))
            })
            .cloned()
            .collect();
        EntityMove::remove_from(&mut preserved, |id| refreshed.contains(&id));
        records.entry(*pos).or_default().extend(preserved);
    }
}

// Use the chunk key of the serialized tree, including for riders whose
// own coordinates can be on the other side of a chunk boundary.
fn captured_positions(groups: &EntitySnapshots) -> Option<FxHashMap<Uuid, ChunkPos>> {
    let mut captured = FxHashMap::default();
    for (&pos, trees) in groups {
        for (tree, _) in trees {
            let mut duplicate = false;
            tree.visit_uuids(&mut |id| {
                duplicate |= captured.insert(id, pos).is_some();
            });
            if duplicate {
                return None;
            }
        }
    }
    Some(captured)
}

pub(super) struct SnapshotSelection<'a> {
    pub(super) entities: &'a [(ChunkPos, &'a Arc<dyn EntityBase>)],
    pub(super) player_owned: &'a FxHashMap<Uuid, ChunkPos>,
}

impl SnapshotSelection<'_> {
    fn changed(&self, captured: &FxHashMap<Uuid, ChunkPos>, busy: &FxHashSet<ChunkPos>) -> bool {
        self.entities.iter().any(|(pos, entity)| {
            entity.get_entity().is_removed()
                || saved_chunk_pos(entity.as_ref()) != *pos
                || match captured.get(&entity.get_entity().entity_uuid) {
                    Some(chunk) => chunk != pos,
                    None => {
                        !busy.contains(pos)
                            && self.player_owned.get(&entity.get_entity().entity_uuid) != Some(pos)
                    }
                }
        })
    }
}

pub(super) struct GeneratedSnapshot {
    // Keep activation excluded until the caller installs the validated cargo records.
    _guards: Arc<[OwnedMutexGuard<()>]>,
    pub(super) records: Option<FxHashMap<ChunkPos, Vec<NbtCompound>>>,
    pub(super) captured: FxHashMap<Uuid, ChunkPos>,
}

impl World {
    pub(super) async fn prepare_generated_snapshot(
        &self,
        selection: SnapshotSelection<'_>,
        live: &FxHashMap<ChunkPos, (SyncEntityChunk, u64)>,
        groups: &EntitySnapshots,
        busy: &FxHashSet<ChunkPos>,
        refused: &mut FxHashSet<ChunkPos>,
        all: bool,
    ) -> Result<Option<GeneratedSnapshot>, String> {
        let selected = selection.entities;
        let Some(mut captured) = captured_positions(groups) else {
            return Ok(None);
        };
        if selection.changed(&captured, busy) {
            return Ok(None);
        }
        let mut chunks: FxHashMap<_, _> = live
            .iter()
            .map(|(&pos, (chunk, _))| (pos, chunk.clone()))
            .collect();
        let mut blocked_chunks = busy.clone();
        let mut errors = Vec::new();
        load_snapshot_chunks(
            &self.level,
            groups.keys().copied(),
            &mut chunks,
            &mut blocked_chunks,
            &mut errors,
        )
        .await;
        let mut blocked = FxHashSet::default();
        if !blocked_chunks.is_empty() {
            for (pos, entity) in selected {
                if blocked_chunks.contains(pos) {
                    blocked.insert(entity.get_entity().entity_uuid);
                }
            }
            // If the vehicle also moved, its dormant chunk has no fresh records.
            load_snapshot_chunks(
                &self.level,
                self.generated_spawns.origins(&blocked).into_iter(),
                &mut chunks,
                &mut blocked_chunks,
                &mut errors,
            )
            .await;
        }
        let mut guards = Vec::with_capacity(chunks.len());
        for (pos, chunk) in &chunks {
            let Ok(guard) = chunk.activation_lock.clone().try_lock_owned() else {
                return Ok(None);
            };
            if self
                .level
                .read_entity_chunk_sync(pos, |current| Arc::ptr_eq(current, chunk))
                != Some(true)
                || chunk.live_revision() != live.get(pos).map(|(_, revision)| *revision)
            {
                return Ok(None);
            }
            guards.push(guard);
        }
        // Reuse the validated passenger trees. Only a blocked transfer needs
        // a filtered copy of the snapshot to carry forward the old riders.
        let mut records = FxHashMap::default();
        let refreshed = protect_blocked_vehicles(
            &self.generated_spawns,
            groups,
            &chunks,
            &mut blocked,
            &mut records,
        );
        let guards: Arc<[_]> = guards.into();
        self.generated_spawns
            .sync(&self.level, &chunks, guards.clone(), all, &blocked)
            .await?;
        if selection.changed(&captured, busy) {
            return Ok(None);
        }
        if !blocked.is_empty() {
            captured.retain(|id, _| refreshed.contains(id));
            preserve_blocked_records(&chunks, &blocked_chunks, &blocked, &refreshed, &mut records);
        }
        if !self.generated_spawns.destinations_match(
            groups,
            &captured,
            &blocked,
            selection.player_owned,
        ) {
            return Ok(None);
        }
        if !errors.is_empty() {
            tracing::warn!("Could not save all entity chunks: {}", errors.join(", "));
            refused.extend(blocked_chunks.difference(busy).copied());
        }
        Ok(Some(GeneratedSnapshot {
            _guards: guards,
            records: (!blocked.is_empty()).then_some(records),
            captured,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{EntityMove, FxHashSet, Move, TransferBatch, Uuid};
    use crate::{entity::ai::test_support::world as test_world, world::tests::cow_for_save_test};

    #[tokio::test]
    async fn transfer_rejects_position_written_before_the_chunk_key_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 528.5);
        let destination = vehicle.get_entity().chunk_pos.load();
        vehicle
            .get_entity()
            .pos
            .store(pumpkin_util::math::vector3::Vector3::new(1056.5, 64.0, 0.5));
        let mut batch = TransferBatch::default();
        assert!(
            batch
                .capture(&vehicle, destination, Uuid::new_v4(), &FxHashSet::default())
                .is_err()
        );
        assert!(batch.records.is_empty());
        assert!(batch.journal.is_empty());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dismount_between_departures_keeps_the_first_transfer_tree()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let vehicle = cow_for_save_test(&world, 528.5);
        let rider = cow_for_save_test(&world, 528.5);
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), rider.clone());
        let destination = vehicle.get_entity().chunk_pos.load();
        let origin = pumpkin_world::chunk_system::ChunkPos::new(0, 0);
        let source = world.level.load_entity_chunk(origin).await?;
        let chunks = [(origin, source)].into_iter().collect();
        let root = vehicle.get_entity().entity_uuid;
        let passenger = rider.get_entity().entity_uuid;
        let movement = |uuid| Move {
            verify_origin: false,
            uuid,
            origin,
            destination: Some((destination, vehicle.clone())),
        };
        let mut batch = TransferBatch::default();
        let transaction = Uuid::new_v4();
        let blocked = FxHashSet::default();
        batch.add(&chunks, &movement(passenger), transaction, &blocked)?;
        vehicle
            .get_entity()
            .remove_passenger_sync(rider.get_entity().entity_id);
        assert!(!vehicle.get_entity().has_passengers());
        batch.add(&chunks, &movement(root), transaction, &blocked)?;
        assert_eq!(batch.records.len(), 1);
        assert_eq!(batch.journal.len(), 2);
        for entry in &batch.journal {
            assert!(EntityMove::contains(&batch.records[&root].1, entry.uuid));
        }
        let mut stale = TransferBatch::default();
        stale.add(&chunks, &movement(root), transaction, &blocked)?;
        assert!(
            stale
                .add(&chunks, &movement(passenger), transaction, &blocked)
                .is_err()
        );
        world.level.shutdown().await;
        Ok(())
    }
}
