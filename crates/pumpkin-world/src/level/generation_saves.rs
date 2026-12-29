use super::{Level, SyncChunk, SyncEntityChunk};
use crate::chunk::{
    ChunkData, ChunkEntityData, ChunkWritingError,
    io::{Dirtiable, FileIO, LoadedData},
};
use crate::generation::entity::GenerationBatch;
use pumpkin_util::math::vector2::Vector2;
use std::{
    io,
    sync::{Arc, Mutex, Weak, atomic::Ordering},
};

pub(super) type PendingBatches = rustc_hash::FxHashMap<Vector2<i32>, Weak<Mutex<GenerationBatch>>>;

impl Level {
    pub(crate) fn note_generation_batch(&self, chunk: &ChunkData) -> bool {
        if !chunk
            .generation_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entities
            .is_empty()
        {
            self.generation_saves
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    Vector2::new(chunk.x, chunk.z),
                    Arc::downgrade(&chunk.generation_entities),
                );
            return true;
        }
        false
    }

    pub(crate) async fn save_terrain_chunks(
        &self,
        chunks: Vec<(Vector2<i32>, SyncChunk)>,
    ) -> Result<(), ChunkWritingError> {
        let mut cleared = Vec::new();
        for (pos, chunk) in &chunks {
            if !self.note_generation_batch(chunk) && chunk.is_dirty() {
                cleared.push((*pos, Arc::downgrade(&chunk.generation_entities)));
            }
        }
        self.chunk_saver
            .save_chunks(&self.level_folder, chunks)
            .await?;
        // A later load or regeneration can already own the same coordinates.
        let mut pending = self
            .generation_saves
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, batch) in cleared {
            if pending.get(&pos).is_some_and(|saved| saved.ptr_eq(&batch)) {
                pending.remove(&pos);
            }
        }
        Ok(())
    }

    /// Stop the writers before converting pending spawns to ordinary entity records.
    /// Older servers ignore terrain batches and drop the receipt when saving entities.
    pub async fn close_storage(&self) -> Result<(), String> {
        self.try_shutdown().await.map_err(|err| err.to_string())?;
        let mut positions: Vec<_> = self
            .generation_saves
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .copied()
            .collect();
        if positions.is_empty() {
            return Ok(());
        }
        positions.sort_unstable_by_key(|pos| (pos.x >> 5, pos.y >> 5));
        let result = self.finish_saved_batches(&positions).await;
        self.flush_all_regions().await;
        result.map_err(|err| format!("Failed to save generated entities: {err}"))
    }

    async fn finish_saved_batches(&self, positions: &[Vector2<i32>]) -> io::Result<()> {
        let hook = self
            .chunk_save_hook()
            .ok_or_else(|| io::Error::other("Missing world for generated entities"))?;
        for (index, group) in positions.chunks(64).enumerate() {
            if index != 0 {
                self.flush_due_regions().await;
            }
            let (tx, mut rx) = tokio::sync::mpsc::channel(group.len());
            self.chunk_saver
                .fetch_chunks(&self.level_folder, group, tx)
                .await;
            let mut terrain = Vec::new();
            let mut entities = Vec::new();
            for _ in group {
                let chunk = match rx.recv().await {
                    Some(LoadedData::Loaded(chunk)) => chunk,
                    Some(LoadedData::Missing(_)) => continue,
                    Some(LoadedData::Error((_, err))) => return Err(io::Error::other(err)),
                    None => {
                        return Err(io::Error::other("Incomplete terrain read during shutdown"));
                    }
                };
                let batch = chunk
                    .generation_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .id;
                if batch == 0 {
                    continue;
                }
                let pos = Vector2::new(chunk.x, chunk.z);
                let saved = self.generation_destination(pos).await?;
                if saved.applied_generation.load(Ordering::Acquire) != batch {
                    let Some((_, pending)) = chunk.pending_generated_entities(&saved) else {
                        continue;
                    };
                    let records = hook.clone().finalize_generation(&saved, pending)?;
                    saved.finish_generation(batch, records);
                }
                entities.push((pos, saved));
                terrain.push((pos, chunk, batch));
            }

            // A failed flush can leave even an existing receipt in memory. Sync it
            // before deleting the only copy of the batch that can still be replayed.
            self.sync_entity_chunks(&entities)
                .await
                .map_err(io::Error::other)?;
            let cleared = terrain
                .into_iter()
                .map(|(pos, chunk, batch)| {
                    chunk.clear_generated_entities(batch);
                    (pos, chunk)
                })
                .collect();
            self.chunk_saver
                .save_chunks(&self.level_folder, cleared)
                .await
                .map_err(io::Error::other)?;
            self.chunk_saver
                .sync_regions(group)
                .await
                .map_err(io::Error::other)?;
        }
        Ok(())
    }

    async fn generation_destination(&self, pos: Vector2<i32>) -> io::Result<SyncEntityChunk> {
        match self.load_single_entity_chunk(pos).await {
            Ok((chunk, _)) => Ok(chunk),
            Err(crate::chunk::ChunkReadingError::ChunkNotExist) => Ok(Arc::new(ChunkEntityData {
                x: pos.x,
                z: pos.y,
                ..Default::default()
            })),
            Err(err) => Err(io::Error::other(err)),
        }
    }
}
