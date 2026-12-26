//! Track each generated mob's last saved chunk until the mob unloads.
//! If it dies or moves again before that chunk activates, its old record
//! must disappear before the chunk can spawn it again.

use super::{
    World, entity_records, merge_entity_records, saved_chunk_pos, saving_vehicle,
    store_entity_records,
};
use crate::entity::{EntityBase, r#type::self_and_passengers};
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
    stored: FxHashMap<Uuid, StoredSpawn>,
    // Activation must see both copies even while a failed transfer is retrying.
    arrivals: FxHashMap<Uuid, StoredSpawn>,
}

#[derive(Default)]
pub(super) struct GeneratedSpawns {
    index: Arc<Mutex<SpawnIndex>>,
    // A cancelled save can leave a transfer finishing in a tracked level task.
    transfer: Arc<tokio::sync::Mutex<PendingTransfer>>,
}

struct Move {
    uuid: Uuid,
    origin: ChunkPos,
    entity: Weak<dyn EntityBase>,
    destination: Option<(ChunkPos, Arc<dyn EntityBase>)>,
}

#[derive(Default)]
struct PendingTransfer {
    destinations: FxHashSet<ChunkPos>,
    departures: FxHashMap<ChunkPos, FxHashSet<Uuid>>,
}

impl GeneratedSpawns {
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

    // A generated vehicle's record may be an ordinary passenger's only copy.
    fn track_passengers(
        &self,
        selected: &[(ChunkPos, &Arc<dyn EntityBase>)],
        blocked: &FxHashSet<Uuid>,
    ) {
        let stored = &mut self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stored;
        if stored.is_empty() {
            return;
        }
        for &(pos, rider) in selected {
            let id = rider.get_entity().entity_uuid;
            if stored.contains_key(&id) || blocked.contains(&id) {
                continue;
            }
            let mut vehicle = saving_vehicle(rider.as_ref());
            while let Some(parent) = vehicle {
                let parent_id = parent.get_entity().entity_uuid;
                if blocked.contains(&parent_id) {
                    break;
                }
                if stored
                    .get(&parent_id)
                    .is_some_and(|spawn| spawn.chunk == pos)
                {
                    stored.insert(
                        id,
                        StoredSpawn {
                            chunk: pos,
                            entity: Arc::downgrade(rider),
                        },
                    );
                    break;
                }
                vehicle = saving_vehicle(parent.as_ref());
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
        self.index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stored
            .retain(|_, spawn| !unloaded.contains(&spawn.chunk));
    }

    fn origins(&self, blocked: &FxHashSet<Uuid>) -> FxHashSet<ChunkPos> {
        let stored = &self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stored;
        blocked
            .iter()
            .filter_map(|id| stored.get(id).map(|spawn| spawn.chunk))
            .collect()
    }

    /// Check the positions captured for detachment. An entity may have
    /// crossed a chunk boundary while the previous records were saving.
    pub(super) fn can_detach(
        &self,
        chunks: &FxHashSet<ChunkPos>,
        selected: &[(ChunkPos, Arc<dyn EntityBase>)],
    ) -> bool {
        let stored = &self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stored;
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
        let stored = &self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stored;
        let mut moves = Vec::new();
        let mut vehicles = FxHashSet::default();
        for (&uuid, spawn) in stored {
            let destination = spawn
                .current()
                .map(|entity| (entity.get_entity().chunk_pos.load(), entity));
            let pos = destination.as_ref().map(|(pos, _)| *pos);
            if pos != Some(spawn.chunk)
                && (all
                    || chunks.contains_key(&spawn.chunk)
                    || pos.is_some_and(|pos| chunks.contains_key(&pos)))
            {
                // A rider can bring a vehicle from a different origin into the
                // same saved record. Journal those departures together.
                if !all
                    && let Some((pos, root)) = &destination
                    && !chunks.contains_key(pos)
                    && root.get_entity().has_passengers()
                    && vehicles.insert(root.get_entity().entity_uuid)
                {
                    for member in self_and_passengers(root) {
                        let id = member.get_entity().entity_uuid;
                        if let Some(other) = stored.get(&id)
                            && other.chunk != *pos
                            && !chunks.contains_key(&other.chunk)
                        {
                            moves.push(Move {
                                uuid: id,
                                origin: other.chunk,
                                entity: other.entity.clone(),
                                destination: destination.clone(),
                            });
                        }
                    }
                }
                moves.push(Move {
                    uuid,
                    origin: spawn.chunk,
                    entity: spawn.entity.clone(),
                    destination,
                });
            }
        }
        moves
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
        let task = level
            .spawn_task(async move {
                let _guards = (guards, extra_guards);
                *transfer = stage_moves(&owner, &endpoints, &moves, &index).await?;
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

async fn stage_moves(
    level: &Level,
    chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
    moves: &[Move],
    index: &Mutex<SpawnIndex>,
) -> Result<PendingTransfer, String> {
    let transaction = Uuid::new_v4();
    let mut journal = Vec::new();
    let mut arrivals = FxHashMap::<_, Vec<_>>::default();
    let mut pending = PendingTransfer::default();
    let mut incoming = FxHashMap::default();
    for movement in moves {
        pending
            .departures
            .entry(movement.origin)
            .or_default()
            .insert(movement.uuid);
        let Some((pos, entity)) = &movement.destination else {
            continue;
        };
        let mut record = NbtCompound::new();
        entity.write_nbt(&mut record);
        if entity.get_entity().chunk_pos.load() != *pos
            || entity.get_entity().is_removed()
            || !EntityMove::contains(&record, movement.uuid)
        {
            return Err("Generated entity moved during serialization".into());
        }
        record.put_uuid("PumpkinMove", transaction);
        incoming.insert(
            movement.uuid,
            StoredSpawn {
                chunk: *pos,
                entity: movement.entity.clone(),
            },
        );
        if record.get_list("Passengers").is_some() {
            for member in self_and_passengers(entity) {
                let id = member.get_entity().entity_uuid;
                if id != movement.uuid && EntityMove::contains(&record, id) {
                    incoming.insert(
                        id,
                        StoredSpawn {
                            chunk: *pos,
                            entity: Arc::downgrade(&member),
                        },
                    );
                }
            }
        }
        arrivals.entry(*pos).or_default().push(record);
        journal.push(EntityMove {
            origin: [movement.origin.x, movement.origin.y],
            destination: [pos.x, pos.y],
            uuid: movement.uuid,
            root: entity.get_entity().entity_uuid,
            transaction,
        });
    }

    if !journal.is_empty() {
        level
            .record_entity_moves(journal)
            .await
            .map_err(|err| err.to_string())?;
        for (pos, mut records) in arrivals {
            let chunk = &chunks[&pos];
            let mut data = chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // An arriving rider can replace a vehicle's saved tree before the
            // next snapshot writes its former passengers as separate entities.
            if !data.is_empty()
                && data
                    .iter()
                    .chain(&records)
                    .any(|record| record.get_list("Passengers").is_some())
            {
                let mut arriving = FxHashSet::default();
                EntityMove::remove_from(&mut records, |id| {
                    arriving.insert(id);
                    false
                });
                EntityMove::remove_departures(&mut data, &arriving);
            }
            merge_entity_records(&mut data, false, records);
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
    chunks: &FxHashMap<ChunkPos, SyncEntityChunk>,
    blocked: &mut FxHashSet<Uuid>,
    records: &mut FxHashMap<ChunkPos, Vec<NbtCompound>>,
) -> FxHashSet<Uuid> {
    for chunk in chunks.values() {
        let data = chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for record in data.iter() {
            protect_vehicle(record, blocked);
        }
    }
    let mut refreshed = FxHashSet::default();
    for fresh in records.values_mut() {
        EntityMove::remove_from(fresh, |id| {
            if blocked.contains(&id) {
                return true;
            }
            refreshed.insert(id);
            false
        });
    }
    refreshed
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

impl World {
    pub(super) async fn save_entities_by_chunk(
        &self,
        entities: &[Arc<dyn EntityBase>],
        live: &FxHashMap<ChunkPos, (SyncEntityChunk, u64)>,
        all: bool,
    ) -> Result<bool, String> {
        let selected: Vec<_> = entities
            .iter()
            .filter(|entity| !entity.get_entity().is_removed())
            .map(|entity| (saved_chunk_pos(entity.as_ref()), entity))
            .collect();
        let mut records = entity_records(selected.iter().copied());
        let mut chunks: FxHashMap<_, _> = live
            .iter()
            .map(|(&pos, (chunk, _))| (pos, chunk.clone()))
            .collect();
        let mut blocked_chunks = FxHashSet::default();
        let mut errors = Vec::new();
        load_snapshot_chunks(
            &self.level,
            records.keys().copied(),
            &mut chunks,
            &mut blocked_chunks,
            &mut errors,
        )
        .await;
        let mut blocked = FxHashSet::default();
        if !blocked_chunks.is_empty() {
            for (pos, entity) in &selected {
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
                return Ok(false);
            };
            if self
                .level
                .read_entity_chunk_sync(pos, |current| Arc::ptr_eq(current, chunk))
                != Some(true)
                || chunk.live_revision() != live.get(pos).map(|(_, revision)| *revision)
            {
                return Ok(false);
            }
            guards.push(guard);
        }
        let refreshed = if blocked.is_empty() {
            FxHashSet::default()
        } else {
            protect_blocked_vehicles(&chunks, &mut blocked, &mut records)
        };
        let guards: Arc<[_]> = guards.into();
        self.generated_spawns
            .sync(&self.level, &chunks, guards.clone(), all, &blocked)
            .await?;
        if selected.iter().any(|(pos, entity)| {
            entity.get_entity().is_removed() || saved_chunk_pos(entity.as_ref()) != *pos
        }) {
            return Ok(false);
        }
        self.generated_spawns.track_passengers(&selected, &blocked);
        for (pos, chunk) in &chunks {
            let mut fresh = records.remove(pos).unwrap_or_default();
            if !blocked.is_empty() {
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
                // Other passengers may have dismounted and saved successfully.
                EntityMove::remove_from(&mut preserved, |id| refreshed.contains(&id));
                fresh.extend(preserved);
            }
            store_entity_records(chunk, fresh);
        }
        drop(guards);
        if !errors.is_empty() {
            return Err(format!(
                "Could not save all entity chunks: {}",
                errors.join(", ")
            ));
        }
        Ok(true)
    }
}
