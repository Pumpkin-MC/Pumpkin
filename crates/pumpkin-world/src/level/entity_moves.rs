//! A crash between region file writes can leave a generated mob in both chunks.
//! On restart, discard the original only if the destination contains the same
//! move ID. Either chunk can load first.

use super::{Level, SyncEntityChunk};
use crate::chunk::{
    ChunkReadingError,
    io::{Dirtiable, run_io, write_file_atomically},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::{FxHashMap, FxHashSet};
use std::{io, path::PathBuf};
use uuid::Uuid;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct EntityMove {
    pub origin: [i32; 2],
    pub destination: [i32; 2],
    pub uuid: Uuid,
    /// A passenger is stored in its vehicle's record.
    pub root: Uuid,
    pub transaction: Uuid,
}

impl EntityMove {
    /// A moved passenger may be several vehicles deep in the saved record.
    #[must_use]
    pub fn contains(record: &NbtCompound, uuid: Uuid) -> bool {
        record.get_uuid("UUID") == Some(uuid)
            || record.get_list("Passengers").is_some_and(|riders| {
                riders.iter().any(
                    |tag| matches!(tag, NbtTag::Compound(rider) if Self::contains(rider, uuid)),
                )
            })
    }

    /// Remove moved passengers without discarding their vehicle or other riders.
    pub fn remove_from(records: &mut Vec<NbtCompound>, remove: impl FnMut(Uuid) -> bool) {
        Self::filter(records, remove, None);
    }

    /// A rider whose vehicle left the chunk needs its own record until the
    /// rider's destination is durable. The rider may also have dismounted here.
    pub fn remove_departures(records: &mut Vec<NbtCompound>, ids: &FxHashSet<Uuid>) {
        let mut remaining = Vec::new();
        Self::filter(records, |id| ids.contains(&id), Some(&mut remaining));
        for rider in remaining {
            if rider
                .get_uuid("UUID")
                .is_none_or(|id| !records.iter().any(|record| Self::contains(record, id)))
            {
                records.push(rider);
            }
        }
    }

    fn filter(
        records: &mut Vec<NbtCompound>,
        mut remove: impl FnMut(Uuid) -> bool,
        mut remaining: Option<&mut Vec<NbtCompound>>,
    ) {
        fn keep(
            record: &mut NbtCompound,
            remove: &mut impl FnMut(Uuid) -> bool,
            remaining: &mut Option<&mut Vec<NbtCompound>>,
        ) -> bool {
            let departed = record.get_uuid("UUID").is_some_and(&mut *remove);
            if departed && remaining.is_none() {
                return false;
            }
            if let Some(NbtTag::List(riders)) = record.child_tags.get_mut("Passengers") {
                riders.retain_mut(|tag| match tag {
                    NbtTag::Compound(rider) => keep(rider, remove, remaining),
                    _ => true,
                });
                if departed && let Some(remaining) = remaining {
                    remaining.extend(riders.drain(..).filter_map(|tag| match tag {
                        NbtTag::Compound(rider) => Some(rider),
                        _ => None,
                    }));
                }
                if riders.is_empty() {
                    record.child_tags.remove("Passengers");
                }
            }
            !departed
        }
        records.retain_mut(|record| keep(record, &mut remove, &mut remaining));
    }
}

impl Level {
    fn move_file(&self) -> PathBuf {
        self.level_folder
            .dim_folder
            .join("data/pumpkin_entity_moves.json")
    }

    /// The caller serializes transfers and holds both chunks' activation locks.
    pub async fn record_entity_moves(&self, moves: Vec<EntityMove>) -> io::Result<()> {
        let path = self.move_file();
        run_io(move || {
            // An earlier write failure may have left both copies on disk.
            if path.try_exists()? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "An unfinished entity transfer needs recovery",
                ));
            }
            let bytes = serde_json::to_vec(&moves)?;
            write_file_atomically(&path, &bytes, true)
        })
        .await
        .map_err(io::Error::other)?
    }

    /// Only retire the recovery record after the origin removals are durable.
    pub async fn finish_entity_moves(&self) -> io::Result<()> {
        tokio::fs::remove_file(self.move_file()).await
    }

    pub(super) async fn recover_entity_moves(&self) -> Result<(), ChunkReadingError> {
        self.recovered_moves
            .get_or_try_init(|| async {
                let bytes = match tokio::fs::read(self.move_file()).await {
                    Ok(bytes) => bytes,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(err) => return Err(ChunkReadingError::IoError(err)),
                };
                let moves: Vec<EntityMove> = serde_json::from_slice(&bytes)
                    .map_err(|err| ChunkReadingError::IoError(io::Error::other(err)))?;
                let mut chunks = FxHashMap::<_, Option<SyncEntityChunk>>::default();
                for movement in &moves {
                    for [x, z] in [movement.origin, movement.destination] {
                        let pos = Vector2::new(x, z);
                        if let std::collections::hash_map::Entry::Vacant(entry) = chunks.entry(pos)
                        {
                            let chunk = match self.load_single_entity_chunk(pos).await {
                                Ok((chunk, _)) => Some(chunk),
                                Err(ChunkReadingError::ChunkNotExist) => None,
                                Err(err) => return Err(err),
                            };
                            entry.insert(chunk);
                        }
                    }
                }
                let mut departures = FxHashMap::<_, FxHashSet<_>>::default();
                for movement in moves {
                    let [x, z] = movement.destination;
                    let Some(destination) = &chunks[&Vector2::new(x, z)] else {
                        continue;
                    };
                    if !destination
                        .data
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .any(|record| {
                            record.get_uuid("UUID") == Some(movement.root)
                                && record.get_uuid("PumpkinMove") == Some(movement.transaction)
                                && EntityMove::contains(record, movement.uuid)
                        })
                    {
                        // The destination never reached disk. The original batch is still valid.
                        continue;
                    }
                    let [x, z] = movement.origin;
                    departures
                        .entry(Vector2::new(x, z))
                        .or_default()
                        .insert(movement.uuid);
                }
                for (pos, ids) in departures {
                    if let Some(origin) = &chunks[&pos] {
                        let mut records = origin
                            .data
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        EntityMove::remove_departures(&mut records, &ids);
                        origin.mark_dirty(true);
                    }
                }
                let dirty = chunks
                    .into_iter()
                    .filter_map(|(pos, chunk)| {
                        chunk
                            .filter(|chunk| chunk.is_dirty())
                            .map(|chunk| (pos, chunk))
                    })
                    .collect::<Vec<_>>();
                self.sync_entity_chunks(&dirty)
                    .await
                    .map_err(|err| ChunkReadingError::IoError(io::Error::other(err)))?;
                self.finish_entity_moves()
                    .await
                    .map_err(ChunkReadingError::IoError)
            })
            .await?;
        Ok(())
    }
}
