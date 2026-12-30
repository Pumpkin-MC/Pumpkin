use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::future::join_all;
use pumpkin_util::math::vector2::Vector2;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use tokio::sync::{OnceCell, mpsc};
use tracing::error;
use xxhash_rust::xxh64::xxh64;

use crate::{
    chunk::{
        ChunkReadingError, ChunkWritingError,
        format::{
            anvil::{AnvilRegion, CHUNK_COUNT, SingleChunkDataSerializer},
            linear::LinearV2File,
            pump::PumpFile,
        },
    },
    level::LevelFolder,
};

use super::{FileIO, LoadedData, RegionFile, region_chunk_index, region_of, run_cpu, run_io};

/// A region nobody touched for this long is closed, once its staged chunks are written.
const REGION_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) trait PathFromLevelFolder {
    const ENTITY_STORAGE: bool = false;

    fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf;
}

// A decoder operates on bytes already read. Codec I/O errors indicate
// malformed input, unlike a failed read from the region file.
fn decode_error(error: ChunkReadingError) -> ChunkReadingError {
    match error {
        ChunkReadingError::IoError(err) => {
            ChunkReadingError::IoError(std::io::Error::new(std::io::ErrorKind::InvalidData, err))
        }
        other => other,
    }
}

struct RegionState<R> {
    file: R,
    staged_since: Option<Instant>,
    /// Set on a save or deletion and cleared only by a successful syncing flush.
    needs_sync: bool,
}

struct RegionEntry<R, D> {
    path: PathBuf,
    region: Vector2<i32>,
    pending: Mutex<FxHashMap<usize, Arc<D>>>,
    save_lock: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    before_stage: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    state: OnceCell<RwLock<RegionState<R>>>,
    /// xxh64 of the NBT last read or staged for each chunk, 0 when unknown. Saving a chunk whose
    /// NBT hashes the same is skipped, which catches chunks marked dirty without a real change.
    hashes: Box<[AtomicU64]>,
    force_write: Mutex<rustc_hash::FxHashSet<usize>>,
    /// Milliseconds since the manager was created.
    last_used: AtomicU64,
}

impl<R: RegionFile, D> RegionEntry<R, D> {
    fn new(now: u64, path: PathBuf, region: Vector2<i32>) -> Self {
        Self {
            path,
            region,
            pending: Mutex::new(FxHashMap::default()),
            save_lock: Arc::default(),
            #[cfg(test)]
            before_stage: Mutex::default(),
            state: OnceCell::new(),
            force_write: Mutex::default(),
            hashes: (0..CHUNK_COUNT).map(|_| AtomicU64::new(0)).collect(),
            last_used: AtomicU64::new(now),
        }
    }

    async fn open(&self) -> Result<(), ChunkReadingError> {
        self.state
            .get_or_try_init(|| async {
                let path = self.path.clone();
                let region = self.region;
                let file = run_io(move || R::open(&path, region)).await.map_err(|_| {
                    ChunkReadingError::IoError(std::io::Error::other("region open task failed"))
                })??;
                Ok(RwLock::new(RegionState {
                    file,
                    staged_since: None,
                    needs_sync: false,
                }))
            })
            .await
            .map(|_| ())
    }

    /// Only valid after `open` succeeded.
    fn state(&self) -> Option<&RwLock<RegionState<R>>> {
        self.state.get()
    }

    fn force_next_write(&self, index: usize) {
        self.force_write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(index);
    }

    fn cache_read_hash(&self, index: usize, nbt: &[u8]) {
        // Keep a hash a concurrent save already recorded.
        let _ = self.hashes[index].compare_exchange(
            0,
            xxh64(nbt, 0),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    fn has_pending_writes(&self, include_unsynced: bool) -> bool {
        let pending = !self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        pending
            || self.state().is_some_and(|state| {
                let state = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.file.has_staged() || (include_unsynced && state.needs_sync)
            })
    }

    fn flush(&self, sync: bool, only_due: bool, indices: Option<&[usize]>) -> std::io::Result<()> {
        let Some(state) = self.state() else {
            return Ok(());
        };
        let mut state = state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if only_due
            && state
                .staged_since
                .is_none_or(|since| since.elapsed() < R::FLUSH_DELAY)
        {
            return Ok(());
        }
        if let Some(indices) = indices {
            state.file.sync_chunks(indices)?;
        } else {
            state.file.flush(sync)?;
        }
        if sync {
            state.needs_sync = false;
        }
        state.staged_since = None;
        Ok(())
    }
}

type EncodedChunk<T> = Result<Option<(usize, u64, T)>, ChunkWritingError>;

// A cancelled await does not stop a Rayon worker. Move the lock and retry data
// through both jobs so a newer save cannot finish before this batch is resolved.
struct RegionSave<R: RegionFile, D: SingleChunkDataSerializer> {
    entry: Arc<RegionEntry<R, D>>,
    retry: FxHashMap<usize, Arc<D>>,
    _lock: tokio::sync::OwnedMutexGuard<()>,
}

impl<R: RegionFile, D: SingleChunkDataSerializer> Drop for RegionSave<R, D> {
    fn drop(&mut self) {
        if !self.retry.is_empty() {
            self.entry.requeue_failed(std::mem::take(&mut self.retry));
        }
    }
}

impl<R: RegionFile, D: SingleChunkDataSerializer> RegionEntry<R, D> {
    async fn read_pending(
        &self,
        chunks: &mut Vec<Vector2<i32>>,
    ) -> Vec<LoadedData<Arc<D>, ChunkReadingError>> {
        let pending_chunks = {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut pending_chunks = Vec::new();
            chunks.retain(|pos| {
                pending.get(&region_chunk_index(*pos)).is_none_or(|chunk| {
                    pending_chunks.push((*pos, chunk.clone()));
                    false
                })
            });
            pending_chunks
        };
        if pending_chunks.is_empty() {
            return Vec::new();
        }
        let positions: Vec<_> = pending_chunks.iter().map(|(pos, _)| *pos).collect();
        run_cpu(move || {
            pending_chunks
                .into_par_iter()
                .map(|(pos, chunk)| {
                    // Loading consumes entity and block-entity NBT; keep the retry source intact.
                    let loaded = R::serialize_chunk(&*chunk)
                        .map_err(|err| {
                            ChunkReadingError::IoError(std::io::Error::other(err.to_string()))
                        })
                        .and_then(|nbt| D::from_bytes(&nbt, pos));
                    match loaded {
                        Ok(chunk) => LoadedData::Loaded(Arc::new(chunk)),
                        Err(err) => LoadedData::Error((pos, err)),
                    }
                })
                .collect()
        })
        .await
        .unwrap_or_else(|err| {
            positions
                .into_iter()
                .map(|pos| {
                    LoadedData::Error((
                        pos,
                        ChunkReadingError::IoError(std::io::Error::other(err.to_string())),
                    ))
                })
                .collect()
        })
    }

    async fn save_pending(self: &Arc<Self>, config: R::Config) -> Result<(), ChunkWritingError> {
        let lock = self.save_lock.clone().lock_owned().await;
        if self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            return Ok(());
        }
        self.open().await.map_err(|err| match err {
            ChunkReadingError::IoError(err) => ChunkWritingError::IoError(err),
            err => ChunkWritingError::IoError(std::io::Error::other(err.to_string())),
        })?;
        let chunks = std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let batch = RegionSave {
            entry: self.clone(),
            retry: chunks.clone(),
            _lock: lock,
        };
        let encoded = run_cpu(move || {
            let entry = &batch.entry;
            let encoded = chunks
                .into_par_iter()
                .map(|(index, chunk)| {
                    // A mutation during serialization must mark the chunk dirty again.
                    chunk.mark_dirty(false);
                    let nbt = R::serialize_chunk(&*chunk)
                        .map_err(|err| ChunkWritingError::ChunkSerializingError(err.to_string()))?;
                    let hash = xxh64(&nbt, 0);
                    if entry.hashes[index].load(Ordering::Relaxed) == hash
                        && !entry
                            .force_write
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .contains(&index)
                    {
                        return Ok(None);
                    }
                    R::encode_chunk(nbt, &config).map(|chunk| Some((index, hash, chunk)))
                })
                .collect::<Vec<_>>();
            (batch, encoded)
        })
        .await;
        let staged = match encoded {
            Ok((mut batch, encoded)) => {
                run_io(move || {
                    batch.entry.stage_encoded(encoded)?;
                    batch.retry.clear();
                    Ok(())
                })
                .await
            }
            Err(err) => Err(err),
        };
        staged.unwrap_or_else(|_| {
            Err(ChunkWritingError::IoError(std::io::Error::other(
                "chunk save task failed",
            )))
        })
    }

    fn stage_encoded(
        &self,
        encoded: Vec<EncodedChunk<R::Encoded>>,
    ) -> Result<(), ChunkWritingError> {
        #[cfg(test)]
        {
            let hook = self.before_stage.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let Some(state) = self.state() else {
            return Err(ChunkWritingError::IoError(std::io::Error::other(
                "region not open",
            )));
        };
        let mut state = state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut error = None;
        for chunk in encoded {
            match chunk {
                Ok(Some((index, hash, chunk))) => {
                    state.file.stage_chunk(index, chunk);
                    self.force_write
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&index);
                    self.hashes[index].store(hash, Ordering::Relaxed);
                }
                Ok(None) => {}
                Err(err) => {
                    error.get_or_insert(err);
                }
            }
        }
        // A failed flush leaves staged chunks even if every retry hash matched.
        if state.file.has_staged() {
            state.needs_sync = true;
            state.staged_since.get_or_insert_with(Instant::now);
            if R::FLUSH_DELAY.is_zero() {
                state
                    .file
                    .flush(false)
                    .map_err(ChunkWritingError::IoError)?;
                state.staged_since = None;
            }
        }
        if let Some(err) = error {
            return Err(err);
        }
        Ok(())
    }

    fn requeue_failed(&self, retry: FxHashMap<usize, Arc<D>>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (index, chunk) in retry {
            chunk.mark_dirty(true);
            // A later save may already have queued a newer chunk at this position.
            pending.entry(index).or_insert(chunk);
        }
    }
}

/// Loads and saves chunks of one storage (block chunks or entity chunks) through a cache of open
/// region files.
///
/// Saving only touches the chunks that changed: the region stays open between saves, chunks
/// whose NBT did not change are skipped, and the region format decides how much of the file a
/// flush rewrites. All file access and compression runs on blocking or Rayon threads.
pub struct ChunkFileManager<R: RegionFile, D> {
    regions: Mutex<RegionCache<R, D>>,
    config: R::Config,
    created: Instant,
}

type RegionCache<R, D> = FxHashMap<Vector2<i32>, Arc<RegionEntry<R, D>>>;

impl<R: RegionFile, D: SingleChunkDataSerializer> ChunkFileManager<R, D> {
    pub fn new(config: R::Config) -> Self {
        Self {
            regions: Mutex::new(FxHashMap::default()),
            config,
            created: Instant::now(),
        }
    }

    fn now(&self) -> u64 {
        self.created.elapsed().as_millis() as u64
    }

    fn entry(&self, region: Vector2<i32>, path: PathBuf) -> Arc<RegionEntry<R, D>> {
        let now = self.now();
        let mut regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = regions
            .entry(region)
            .or_insert_with(|| Arc::new(RegionEntry::new(now, path, region)));
        entry.last_used.store(now, Ordering::Relaxed);
        entry.clone()
    }

    fn entries(&self) -> Vec<Arc<RegionEntry<R, D>>> {
        self.regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Idle or over-capacity regions with no staged chunks or operation in flight.
    fn eviction_candidates(&self) -> Vec<Arc<RegionEntry<R, D>>> {
        let now = self.now();
        let idle_ms = REGION_IDLE_TIMEOUT.as_millis() as u64;
        let regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // The map holds the only reference while nothing uses the entry, and new references are
        // only handed out under this lock.
        let mut closable: Vec<_> = regions
            .values()
            .filter(|entry| Arc::strong_count(entry) == 1 && !entry.has_pending_writes(false))
            .map(|entry| (entry, entry.last_used.load(Ordering::Relaxed)))
            .collect();
        closable.sort_unstable_by_key(|(_, last_used)| *last_used);

        let over_capacity = regions.len().saturating_sub(R::CACHE_CAPACITY);
        closable
            .into_iter()
            .enumerate()
            .take_while(|(i, (_, last_used))| {
                *i < over_capacity || now.saturating_sub(*last_used) >= idle_ms
            })
            .map(|(_, (entry, _))| entry.clone())
            .collect()
    }

    fn close_flushed(&self, flushed: Vec<Arc<RegionEntry<R, D>>>) {
        let mut regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in flushed {
            // A save may have finished after the sync and released its reference.
            if Arc::strong_count(&entry) == 2 && !entry.has_pending_writes(true) {
                regions.remove(&entry.region);
            }
        }
    }

    fn forget_chunk_hash(&self, pos: Vector2<i32>) {
        if let Some(entry) = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&region_of(pos))
        {
            entry.force_next_write(region_chunk_index(pos));
        }
    }

    async fn sync_regions(&self, positions: &[Vector2<i32>]) -> Result<(), ChunkWritingError> {
        let mut regions = FxHashMap::<_, Vec<usize>>::default();
        for &pos in positions {
            regions
                .entry(region_of(pos))
                .or_default()
                .push(region_chunk_index(pos));
        }
        let entries: Vec<_> = self
            .entries()
            .into_iter()
            .filter_map(|entry| {
                regions
                    .remove(&entry.region)
                    .map(|indices| (entry, indices))
            })
            .collect();
        for (entry, _) in &entries {
            entry.save_pending(self.config.clone()).await?;
        }
        run_io(move || {
            entries
                .iter()
                .try_for_each(|(entry, indices)| entry.flush(true, false, Some(indices)))
        })
        .await
        .map_err(|err| ChunkWritingError::IoError(std::io::Error::other(err.to_string())))?
        .map_err(ChunkWritingError::IoError)
    }

    async fn flush_entries(
        &self,
        mut entries: Vec<Arc<RegionEntry<R, D>>>,
        sync: bool,
    ) -> Vec<Arc<RegionEntry<R, D>>> {
        if entries.is_empty() {
            return entries;
        }
        join_all(entries.iter().map(|entry| async {
            if let Err(err) = entry.save_pending(self.config.clone()).await {
                error!("Failed saving pending chunks: {err}");
            }
        }))
        .await;
        run_io(move || {
            entries.retain(|entry| match entry.flush(sync, !sync, None) {
                Ok(()) => sync,
                Err(err) => {
                    error!("Failed writing region file: {err}");
                    false
                }
            });
            entries
        })
        .await
        .unwrap_or_else(|_| {
            error!("Region flush task failed");
            Vec::new()
        })
    }
}

impl<R, D> FileIO for ChunkFileManager<R, D>
where
    R: RegionFile,
    D: SingleChunkDataSerializer + PathFromLevelFolder,
{
    type Data = Arc<D>;

    async fn fetch_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunk_coords: &'a [Vector2<i32>],
        stream: mpsc::Sender<LoadedData<Self::Data, ChunkReadingError>>,
    ) {
        let mut regions_chunks: FxHashMap<Vector2<i32>, Vec<Vector2<i32>>> = FxHashMap::default();
        for at in chunk_coords {
            regions_chunks.entry(region_of(*at)).or_default().push(*at);
        }

        let region_tasks = regions_chunks.into_iter().map(|(region, chunks)| {
            let stream = stream.clone();
            async move {
                let path = D::file_path(folder, &R::file_name(region));
                let entry = self.entry(region, path.clone());
                let save = entry.save_lock.lock().await;
                let mut disk_chunks = chunks;
                for loaded in entry.read_pending(&mut disk_chunks).await {
                    if stream.send(loaded).await.is_err() {
                        return;
                    }
                }
                if disk_chunks.is_empty() {
                    return;
                }
                if let Err(err) = entry.open().await {
                    error!("Failed to open region file {}: {err}", path.display());
                    for pos in disk_chunks {
                        let err = if err.is_invalid_chunk_data() {
                            ChunkReadingError::RegionIsInvalid
                        } else {
                            ChunkReadingError::IoError(std::io::Error::other(
                                "region file could not be opened",
                            ))
                        };
                        if stream.send(LoadedData::Error((pos, err))).await.is_err() {
                            return;
                        }
                    }
                    return;
                }

                let read_entry = entry.clone();
                let Ok(raw_chunks) = run_io(move || {
                    let Some(state) = read_entry.state() else {
                        return Vec::new();
                    };
                    let state = state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    disk_chunks
                        .into_iter()
                        .map(|pos| {
                            let index = region_chunk_index(pos);
                            let result = if D::ENTITY_STORAGE {
                                state.file.read_entity_chunk(index)
                            } else {
                                state.file.read_chunk(index)
                            };
                            (pos, result)
                        })
                        .collect::<Vec<_>>()
                })
                .await
                else {
                    error!("Region read task failed for {}", path.display());
                    return;
                };
                drop(save);

                let (tx, mut rx) = mpsc::channel(raw_chunks.len().max(1));
                rayon::spawn(move || {
                    raw_chunks.into_par_iter().for_each(|(pos, nbt)| {
                        let loaded = match nbt {
                            Ok(None) => LoadedData::Missing(pos),
                            Ok(Some(raw)) => match R::decode_chunk(raw).map_err(decode_error) {
                                Err(err) => LoadedData::Error((pos, err)),
                                Ok(nbt) => {
                                    entry.cache_read_hash(region_chunk_index(pos), &nbt);
                                    match D::from_bytes(&nbt, pos) {
                                        Ok(chunk) => LoadedData::Loaded(Arc::new(chunk)),
                                        Err(err) => LoadedData::Error((pos, err)),
                                    }
                                }
                            },
                            Err(err) => LoadedData::Error((pos, err)),
                        };
                        let _ = tx.blocking_send(loaded);
                    });
                });

                while let Some(item) = rx.recv().await {
                    if stream.send(item).await.is_err() {
                        return;
                    }
                }
            }
        });

        join_all(region_tasks).await;
    }

    async fn save_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunks_data: Vec<(Vector2<i32>, Self::Data)>,
    ) -> Result<(), ChunkWritingError> {
        let mut entries = FxHashMap::default();
        for (pos, chunk) in chunks_data {
            if chunk.is_dirty() {
                let region = region_of(pos);
                let entry = entries.entry(region).or_insert_with(|| {
                    self.entry(region, D::file_path(folder, &R::file_name(region)))
                });
                entry
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(region_chunk_index(pos), chunk);
            }
        }

        let results = join_all(
            entries
                .values()
                .map(|entry| entry.save_pending(self.config.clone())),
        )
        .await;
        results.into_iter().find(Result::is_err).unwrap_or(Ok(()))
    }

    async fn flush_due(&self) {
        self.flush_entries(self.entries(), false).await;
        let flushed = self.flush_entries(self.eviction_candidates(), true).await;
        self.close_flushed(flushed);
    }

    async fn flush_all(&self) {
        let flushed = self.flush_entries(self.entries(), true).await;
        self.close_flushed(flushed);
    }

    async fn is_chunk_generated(&self, folder: &LevelFolder, coord: Vector2<i32>) -> bool {
        let region = region_of(coord);
        let index = region_chunk_index(coord);
        let path = D::file_path(folder, &R::file_name(region));

        let cached = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&region)
            .cloned();

        let entry = if let Some(entry) = cached {
            if entry
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&index)
            {
                return true;
            }
            if entry.state().is_none() && !path.exists() {
                return false;
            }
            entry
        } else {
            if !path.exists() {
                return false;
            }
            self.entry(region, path)
        };

        let _save = entry.save_lock.lock().await;
        if entry
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&index)
        {
            return true;
        }
        if entry.open().await.is_err() {
            return false;
        }
        entry.state().is_some_and(|state| {
            state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .file
                .has_chunk(index)
        })
    }

    async fn delete_chunk(&self, folder: &LevelFolder, coord: Vector2<i32>) -> bool {
        self.try_delete_chunk(folder, coord)
            .await
            .unwrap_or_else(|err| {
                error!("Failed to delete chunk {coord:?}: {err}");
                false
            })
    }
}

impl<R: RegionFile, D: SingleChunkDataSerializer> ChunkFileManager<R, D> {
    async fn try_delete_chunk(
        &self,
        folder: &LevelFolder,
        coord: Vector2<i32>,
    ) -> std::io::Result<bool>
    where
        D: PathFromLevelFolder,
    {
        let region = region_of(coord);
        let index = region_chunk_index(coord);
        let path = D::file_path(folder, &R::file_name(region));
        let entry = self.entry(region, path.clone());
        let save = entry.save_lock.clone().lock_owned().await;
        // A failed or cancelled delete must leave the retry source readable.
        // RegionSave restores it before unlocking unless a newer save won.
        let mut batch = RegionSave {
            entry: entry.clone(),
            retry: FxHashMap::default(),
            _lock: save,
        };
        let pending = entry
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&index);
        if let Some(chunk) = pending {
            batch.retry.insert(index, chunk);
        }
        entry.force_next_write(index);
        if entry.state().is_none() && !tokio::fs::try_exists(&path).await? {
            return Ok(batch.retry.remove(&index).is_some());
        }
        entry.open().await.map_err(std::io::Error::other)?;
        run_io(move || {
            let state = entry
                .state()
                .ok_or_else(|| std::io::Error::other("Region file is not open"))?;
            let mut state = state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let result = state.file.delete_chunk(index);
            state.needs_sync |= !matches!(result, Ok(false));
            let deleted = result?;
            if state.needs_sync {
                state.file.sync_chunks(&[])?;
                state.staged_since = None;
                state.needs_sync = false;
            }
            Ok(batch.retry.remove(&index).is_some() || deleted)
        })
        .await
        .map_err(std::io::Error::other)?
    }
}

pub enum LevelFileIO<D> {
    Linear(ChunkFileManager<LinearV2File, D>),
    Anvil(ChunkFileManager<AnvilRegion, D>),
    Pump(ChunkFileManager<PumpFile, D>),
}

impl<D: SingleChunkDataSerializer> LevelFileIO<D> {
    pub(crate) fn forget_chunk_hash(&self, pos: Vector2<i32>) {
        match self {
            Self::Linear(io) => io.forget_chunk_hash(pos),
            Self::Anvil(io) => io.forget_chunk_hash(pos),
            Self::Pump(io) => io.forget_chunk_hash(pos),
        }
    }

    pub(crate) async fn try_delete_chunk(
        &self,
        folder: &LevelFolder,
        coord: Vector2<i32>,
    ) -> std::io::Result<bool>
    where
        D: PathFromLevelFolder,
    {
        match self {
            Self::Linear(io) => io.try_delete_chunk(folder, coord).await,
            Self::Anvil(io) => io.try_delete_chunk(folder, coord).await,
            Self::Pump(io) => io.try_delete_chunk(folder, coord).await,
        }
    }

    pub(crate) async fn sync_regions(
        &self,
        positions: &[Vector2<i32>],
    ) -> Result<(), ChunkWritingError> {
        match self {
            Self::Linear(io) => io.sync_regions(positions).await,
            Self::Anvil(io) => io.sync_regions(positions).await,
            Self::Pump(io) => io.sync_regions(positions).await,
        }
    }
}

impl<D> FileIO for LevelFileIO<D>
where
    D: SingleChunkDataSerializer + PathFromLevelFolder,
{
    type Data = Arc<D>;

    async fn fetch_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunk_coords: &'a [Vector2<i32>],
        stream: mpsc::Sender<LoadedData<Self::Data, ChunkReadingError>>,
    ) {
        match self {
            Self::Linear(io) => io.fetch_chunks(folder, chunk_coords, stream).await,
            Self::Anvil(io) => io.fetch_chunks(folder, chunk_coords, stream).await,
            Self::Pump(io) => io.fetch_chunks(folder, chunk_coords, stream).await,
        }
    }

    async fn save_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunks_data: Vec<(Vector2<i32>, Self::Data)>,
    ) -> Result<(), ChunkWritingError> {
        match self {
            Self::Linear(io) => io.save_chunks(folder, chunks_data).await,
            Self::Anvil(io) => io.save_chunks(folder, chunks_data).await,
            Self::Pump(io) => io.save_chunks(folder, chunks_data).await,
        }
    }

    async fn flush_due(&self) {
        match self {
            Self::Linear(io) => io.flush_due().await,
            Self::Anvil(io) => io.flush_due().await,
            Self::Pump(io) => io.flush_due().await,
        }
    }

    async fn flush_all(&self) {
        match self {
            Self::Linear(io) => io.flush_all().await,
            Self::Anvil(io) => io.flush_all().await,
            Self::Pump(io) => io.flush_all().await,
        }
    }

    async fn is_chunk_generated(&self, folder: &LevelFolder, coord: Vector2<i32>) -> bool {
        match self {
            Self::Linear(io) => io.is_chunk_generated(folder, coord).await,
            Self::Anvil(io) => io.is_chunk_generated(folder, coord).await,
            Self::Pump(io) => io.is_chunk_generated(folder, coord).await,
        }
    }

    async fn delete_chunk(&self, folder: &LevelFolder, coord: Vector2<i32>) -> bool {
        match self {
            Self::Linear(io) => io.delete_chunk(folder, coord).await,
            Self::Anvil(io) => io.delete_chunk(folder, coord).await,
            Self::Pump(io) => io.delete_chunk(folder, coord).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{ChunkEntityData, ChunkSerializingError, io::Dirtiable};
    use bytes::Bytes;
    use pumpkin_config::chunk::AnvilChunkConfig;
    use std::{path::Path, sync::atomic::AtomicBool};

    fn folder(root: &Path) -> LevelFolder {
        LevelFolder {
            root_folder: root.into(),
            dim_folder: root.into(),
            region_folder: root.join("region"),
            entities_folder: root.join("entities"),
            poi_folder: root.join("poi"),
        }
    }

    fn entity_chunk(x: i32) -> ChunkEntityData {
        ChunkEntityData {
            x,
            z: 0,
            data: Mutex::new(Vec::new()),
            live: AtomicBool::new(false),
            activation_lock: std::sync::Arc::default(),
            activation_revision: std::sync::atomic::AtomicU64::new(0),
            generation_pending_sync: AtomicBool::new(false),
            applied_generation: std::sync::atomic::AtomicU64::new(0),
            dirty: AtomicBool::new(true),
        }
    }

    struct FallibleChunk {
        chunk: ChunkEntityData,
        bytes: Bytes,
        fail: AtomicBool,
    }

    impl FallibleChunk {
        fn new(x: i32, fail: bool) -> Self {
            let chunk = entity_chunk(x);
            Self {
                // Reuse identical bytes across retries regardless of NBT compound key order.
                bytes: chunk.to_bytes().unwrap(),
                chunk,
                fail: AtomicBool::new(fail),
            }
        }
    }

    impl Dirtiable for FallibleChunk {
        fn is_dirty(&self) -> bool {
            self.chunk.is_dirty()
        }

        fn mark_dirty(&self, flag: bool) {
            self.chunk.mark_dirty(flag);
        }
    }

    impl PathFromLevelFolder for FallibleChunk {
        fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf {
            ChunkEntityData::file_path(folder, file_name)
        }
    }

    impl SingleChunkDataSerializer for FallibleChunk {
        fn to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
            if self.fail.load(Ordering::Relaxed) {
                return Err(ChunkSerializingError::ErrorSerializingChunk(
                    pumpkin_nbt::Error::SerdeError("serialization failed".into()),
                ));
            }
            Ok(self.bytes.clone())
        }

        fn from_bytes(bytes: &Bytes, pos: Vector2<i32>) -> Result<Self, ChunkReadingError> {
            Ok(Self {
                chunk: ChunkEntityData::from_bytes(bytes, pos)?,
                bytes: bytes.clone(),
                fail: AtomicBool::new(false),
            })
        }

        fn position(&self) -> (i32, i32) {
            self.chunk.position()
        }
    }

    #[tokio::test]
    async fn cancelled_vehicle_staging_cannot_overtake_newer_cargo() {
        use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, ChunkEntityData>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(0, 0);
        let entry = manager.entry(pos, folder.entities_folder.join("r.0.0.mca"));
        let (paused, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        *entry.before_stage.lock().unwrap() = Some(Box::new(move || {
            paused.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
        }));
        let mut first =
            Box::pin(manager.save_chunks(&folder, vec![(pos, Arc::new(entity_chunk(0)))]));
        tokio::select! {
            result = &mut first => panic!("save finished before staging: {result:?}"),
            result = ready => result.unwrap(),
        }
        drop(first);
        let serialized = entry.save_lock.try_lock().is_err();
        let mut diamond = NbtCompound::new();
        diamond.put_string("id", "minecraft:diamond".into());
        diamond.put_int("count", 1);
        diamond.put_byte("Slot", 0);
        let mut boat = NbtCompound::new();
        boat.put_string("id", "minecraft:oak_chest_boat".into());
        boat.put_list("Items", vec![NbtTag::Compound(diamond)]);
        let newer = Arc::new(entity_chunk(0));
        newer.data.lock().unwrap().push(boat.clone());
        let mut second = Box::pin(manager.save_chunks(&folder, vec![(pos, newer)]));
        let result = tokio::select! {
            biased;
            result = &mut second => Some(result),
            () = std::future::ready(()) => None,
        };
        release.send(()).unwrap();
        assert!(serialized, "detached staging released the region lock");
        assert!(result.is_none());
        second.await.unwrap();
        manager.sync_regions(&[pos]).await.unwrap();
        let region = AnvilRegion::open(&entry.path, pos).unwrap();
        let nbt = AnvilRegion::decode_chunk(region.read_chunk(0).unwrap().unwrap()).unwrap();
        let chunk = ChunkEntityData::from_bytes(&nbt, pos).unwrap();
        assert_eq!(*chunk.data.lock().unwrap(), vec![boat]);
    }

    #[tokio::test]
    async fn writes_after_sync_keep_region_open_until_next_sync() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, ChunkEntityData>::new(AnvilChunkConfig::default());
        let save = |x| {
            manager.save_chunks(
                &folder,
                vec![(Vector2::new(x, 0), Arc::new(entity_chunk(x)))],
            )
        };

        save(0).await.unwrap();
        let flushed = manager.flush_entries(manager.entries(), true).await;
        save(1).await.unwrap();
        manager.close_flushed(flushed);
        assert_eq!(manager.entries().len(), 1);

        let flushed = manager.flush_entries(manager.entries(), true).await;
        assert!(manager.delete_chunk(&folder, Vector2::new(1, 0)).await);
        // Deletion syncs the file before returning, so the entry can close.
        manager.close_flushed(flushed);
        assert!(manager.entries().is_empty());
        assert!(
            manager
                .is_chunk_generated(&folder, Vector2::new(0, 0))
                .await
        );
        assert!(
            !manager
                .is_chunk_generated(&folder, Vector2::new(1, 0))
                .await
        );
    }

    #[tokio::test]
    async fn failed_delete_flush_retries_an_identical_pending_save() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager = ChunkFileManager::<LinearV2File, FallibleChunk>::new(());
        let pos = Vector2::new(0, 0);
        let chunk = Arc::new(FallibleChunk::new(0, false));
        let save = || manager.save_chunks(&folder, vec![(pos, chunk.clone())]);
        save().await.unwrap();
        manager.sync_regions(&[pos]).await.unwrap();

        chunk.mark_dirty(true);
        chunk.fail.store(true, Ordering::Relaxed);
        assert!(save().await.is_err());
        chunk.fail.store(false, Ordering::Relaxed);

        // Linear removes the in-memory slot before replacing the file.
        let path = folder.entities_folder.join(LinearV2File::file_name(pos));
        let temp = path.with_extension("tmp");
        std::fs::create_dir(&temp).unwrap();
        assert!(manager.try_delete_chunk(&folder, pos).await.is_err());
        std::fs::remove_dir(temp).unwrap();

        manager.sync_regions(&[pos]).await.unwrap();
        let reopened = LinearV2File::open(&path, pos).unwrap();
        assert_eq!(
            reopened
                .read_chunk(region_chunk_index(pos))
                .unwrap()
                .as_ref(),
            Some(&chunk.bytes)
        );
    }

    #[tokio::test]
    async fn failed_idle_sync_keeps_region_open_for_retry() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let mut manager = ChunkFileManager::<LinearV2File, ChunkEntityData>::new(());
        let pos = Vector2::new(0, 0);
        manager
            .save_chunks(&folder, vec![(pos, Arc::new(entity_chunk(0)))])
            .await
            .unwrap();
        // Write the staged chunk, as a periodic flush would once it is due.
        manager.entries()[0].flush(false, false, None).unwrap();
        manager.created -= REGION_IDLE_TIMEOUT;

        let path = folder.entities_folder.join(LinearV2File::file_name(pos));
        let moved = dir.path().join("moved");
        std::fs::rename(&path, &moved).unwrap();
        manager.flush_due().await;
        assert_eq!(manager.entries().len(), 1);

        std::fs::rename(moved, path).unwrap();
        manager.flush_due().await;
        assert!(manager.entries().is_empty());
    }

    #[tokio::test]
    async fn retry_flushes_unchanged_staged_chunks() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, FallibleChunk>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(0, 0);
        let path = folder.entities_folder.join(AnvilRegion::file_name(pos));
        // Block file creation after open so only the flush fails.
        manager.entry(pos, path.clone()).open().await.unwrap();
        std::fs::create_dir_all(&path).unwrap();
        let chunk = Arc::new(FallibleChunk::new(0, false));
        let save = || manager.save_chunks(&folder, vec![(pos, chunk.clone())]);
        assert!(save().await.is_err());
        assert!(chunk.is_dirty());
        assert!(save().await.is_err());

        std::fs::remove_dir(&path).unwrap();
        save().await.unwrap();
        assert!(!chunk.is_dirty());
        let reopened = AnvilRegion::open(&path, pos).unwrap();
        let nbt = AnvilRegion::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap();
        assert_eq!(nbt, chunk.bytes);
    }

    #[tokio::test]
    async fn late_read_after_delete_cannot_skip_identical_replacement() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, FallibleChunk>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(0, 0);
        let path = folder.entities_folder.join(AnvilRegion::file_name(pos));
        let chunk = Arc::new(FallibleChunk::new(0, false));
        let save = || manager.save_chunks(&folder, vec![(pos, chunk.clone())]);
        save().await.unwrap();

        // Split the fetch at the point where it releases the save lock before decoding.
        let entry = manager.entry(pos, path.clone());
        let raw = entry
            .state()
            .unwrap()
            .read()
            .unwrap()
            .file
            .read_entity_chunk(0)
            .unwrap()
            .unwrap();
        assert!(manager.delete_chunk(&folder, pos).await);
        let bytes = AnvilRegion::decode_chunk(raw).unwrap();
        entry.cache_read_hash(0, &bytes);

        chunk.mark_dirty(true);
        save().await.unwrap();
        manager.sync_regions(&[pos]).await.unwrap();
        let reopened = AnvilRegion::open(&path, pos).unwrap();
        let restored = reopened
            .read_entity_chunk(0)
            .unwrap()
            .expect("replacement missing");
        assert_eq!(AnvilRegion::decode_chunk(restored).unwrap(), bytes);
    }

    #[tokio::test]
    async fn failed_delete_requeues_pending_entity_data() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, FallibleChunk>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(0, 0);
        let path = folder.entities_folder.join(AnvilRegion::file_name(pos));
        manager
            .save_chunks(&folder, vec![(pos, Arc::new(FallibleChunk::new(0, false)))])
            .await
            .unwrap();
        let original = std::fs::read(&path).unwrap();
        let mut replacement = FallibleChunk::new(0, true);
        let mut entity = pumpkin_nbt::compound::NbtCompound::new();
        entity.put_string("id", "minecraft:item".into());
        replacement.chunk.data.lock().unwrap().push(entity);
        replacement.bytes = replacement.chunk.to_bytes().unwrap();
        let pending = Arc::new(replacement);
        assert!(
            manager
                .save_chunks(&folder, vec![(pos, pending.clone())])
                .await
                .is_err()
        );
        pending.fail.store(false, Ordering::Relaxed);

        // The cached location still exists, but the external stub probe fails.
        std::fs::write(&path, []).unwrap();
        assert!(!manager.delete_chunk(&folder, pos).await);
        std::fs::write(&path, original).unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        manager.fetch_chunks(&folder, &[pos], tx).await;
        let Some(LoadedData::Loaded(chunk)) = rx.recv().await else {
            panic!("missing pending replacement");
        };
        assert_eq!(chunk.bytes, pending.bytes);
        manager.sync_regions(&[pos]).await.unwrap();
        let reopened = AnvilRegion::open(&path, pos).unwrap();
        let raw = reopened.read_entity_chunk(0).unwrap().unwrap();
        assert_eq!(AnvilRegion::decode_chunk(raw).unwrap(), pending.bytes);
    }

    #[tokio::test]
    async fn failed_region_open_retries_unloaded_chunks() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let entities = &folder.entities_folder;
        // Block the file itself: a non-directory parent can report NotFound on Windows.
        let path = entities.join(AnvilRegion::file_name(Vector2::new(0, 0)));
        std::fs::create_dir_all(&path).unwrap();
        let manager =
            ChunkFileManager::<AnvilRegion, ChunkEntityData>::new(AnvilChunkConfig::default());
        let chunk = Arc::new(entity_chunk(0));
        let mut entity = pumpkin_nbt::compound::NbtCompound::new();
        entity.put_string("id", "minecraft:item".into());
        entity.put_int("Age", 123);
        chunk.data.lock().unwrap().push(entity.clone());
        assert!(
            manager
                .save_chunks(&folder, vec![(Vector2::new(0, 0), chunk.clone())])
                .await
                .is_err()
        );
        assert!(chunk.is_dirty());
        drop(chunk);
        assert!(!manager.delete_chunk(&folder, Vector2::new(0, 0)).await);
        std::fs::remove_dir(&path).unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        manager
            .fetch_chunks(&folder, &[Vector2::new(0, 0)], tx)
            .await;
        let Some(LoadedData::Loaded(chunk)) = rx.recv().await else {
            panic!("pending chunk was not returned");
        };
        assert_eq!(
            std::mem::take(&mut *chunk.data.lock().unwrap()),
            vec![entity.clone()]
        );
        drop(chunk);
        manager.flush_all().await;

        let reopened = AnvilRegion::open(&path, Vector2::new(0, 0)).unwrap();
        let nbt = AnvilRegion::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap();
        let chunk = ChunkEntityData::from_bytes(&nbt, Vector2::new(0, 0)).unwrap();
        assert_eq!(*chunk.data.lock().unwrap(), vec![entity]);
    }

    #[tokio::test]
    async fn serialization_failure_preserves_the_rest_of_the_batch() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, FallibleChunk>::new(AnvilChunkConfig::default());
        let chunks = [false, true].map(|fail| Arc::new(FallibleChunk::new(i32::from(fail), fail)));
        assert!(
            manager
                .save_chunks(
                    &folder,
                    chunks
                        .iter()
                        .enumerate()
                        .map(|(index, chunk)| (Vector2::new(index as i32, 0), chunk.clone()))
                        .collect(),
                )
                .await
                .is_err()
        );
        let path = folder.entities_folder.join("r.0.0.mca");
        let region = AnvilRegion::open(&path, Vector2::new(0, 0)).unwrap();
        assert!(region.read_chunk(0).unwrap().is_some());
        assert!(chunks[1].is_dirty());
        chunks[1].fail.store(false, Ordering::Relaxed);
        drop(chunks);
        manager.flush_all().await;
        let region = AnvilRegion::open(&path, Vector2::new(0, 0)).unwrap();
        assert!(region.read_chunk(1).unwrap().is_some());
    }

    #[tokio::test]
    async fn chunk_generated_and_deleted_across_lifecycle() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, ChunkEntityData>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(3, 5);
        let other_pos = Vector2::new(4, 5);

        assert!(!manager.is_chunk_generated(&folder, pos).await);
        assert!(!folder.entities_folder.join("r.0.0.mca").exists());
        assert!(!manager.delete_chunk(&folder, pos).await);

        let chunk = Arc::new(ChunkEntityData {
            x: pos.x,
            z: pos.y,
            data: Mutex::new(Vec::new()),
            live: AtomicBool::new(false),
            activation_lock: std::sync::Arc::default(),
            activation_revision: std::sync::atomic::AtomicU64::new(0),
            generation_pending_sync: AtomicBool::new(false),
            applied_generation: std::sync::atomic::AtomicU64::new(0),
            dirty: AtomicBool::new(true),
        });
        manager
            .save_chunks(&folder, vec![(pos, chunk)])
            .await
            .unwrap();

        assert!(manager.is_chunk_generated(&folder, pos).await);
        assert!(!manager.is_chunk_generated(&folder, other_pos).await);

        assert!(manager.delete_chunk(&folder, pos).await);
        assert!(!manager.is_chunk_generated(&folder, pos).await);
        assert!(!manager.delete_chunk(&folder, pos).await);

        let reopened = AnvilRegion::open(
            &folder.entities_folder.join("r.0.0.mca"),
            Vector2::new(0, 0),
        )
        .unwrap();
        assert!(!reopened.has_chunk(region_chunk_index(pos)));
    }

    #[tokio::test]
    async fn oversized_nbt_write_preserves_existing_chunk_and_neighbor() {
        use crate::chunk::{ChunkData, format::pump::PumpFile};
        use pumpkin_nbt::tag::NbtTag;

        async fn check<R: RegionFile>(config: R::Config) {
            let dir = tempfile::TempDir::new().unwrap();
            let folder = folder(dir.path());
            let manager = ChunkFileManager::<R, ChunkData>::new(config);
            let bad_pos = Vector2::new(0, 0);
            let good_pos = Vector2::new(1, 0);

            let bad = ChunkData::empty_sync(bad_pos.x, bad_pos.y);
            bad.set_custom_data("plugin", "note", NbtTag::String("before".into()));
            let good = ChunkData::empty_sync(good_pos.x, good_pos.y);
            good.set_custom_data("plugin", "note", NbtTag::String("v1".into()));
            manager
                .save_chunks(
                    &folder,
                    vec![(bad_pos, bad.clone()), (good_pos, good.clone())],
                )
                .await
                .unwrap();
            manager.flush_all().await;

            bad.set_custom_data("plugin", "note", NbtTag::String("x".repeat(65_536).into()));
            good.set_custom_data("plugin", "note", NbtTag::String("v2".into()));
            let err = manager
                .save_chunks(
                    &folder,
                    vec![(bad_pos, bad.clone()), (good_pos, good.clone())],
                )
                .await;
            assert!(matches!(
                err,
                Err(ChunkWritingError::ChunkSerializingError(_))
            ));
            assert!(bad.is_dirty());
            manager.flush_all().await;

            let path = folder.region_folder.join(R::file_name(Vector2::new(0, 0)));
            let reopened = R::open(&path, Vector2::new(0, 0)).unwrap();
            let bad_bytes = R::decode_chunk(
                reopened
                    .read_chunk(region_chunk_index(bad_pos))
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            let reloaded_bad = ChunkData::from_bytes(&bad_bytes, bad_pos).unwrap();
            assert_eq!(
                reloaded_bad.get_custom_data("plugin", "note"),
                Some(NbtTag::String("before".into()))
            );
            let good_bytes = R::decode_chunk(
                reopened
                    .read_chunk(region_chunk_index(good_pos))
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            let reloaded_good = ChunkData::from_bytes(&good_bytes, good_pos).unwrap();
            assert_eq!(
                reloaded_good.get_custom_data("plugin", "note"),
                Some(NbtTag::String("v2".into()))
            );
        }

        check::<AnvilRegion>(AnvilChunkConfig::default()).await;
        check::<PumpFile>(()).await;
    }
}
