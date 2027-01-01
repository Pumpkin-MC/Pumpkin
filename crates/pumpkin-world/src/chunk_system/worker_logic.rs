//! Workers load, generate, and save chunks for the [generation scheduler](super::schedule).
//!
//! A disk read can return a complete chunk, a partially generated chunk, or
//! no chunk at all. The reader captures the level's generator when it handles
//! the result. If generation still has work to do, the scheduler keeps that
//! snapshot with the proto chunk so later stages use the same configuration.
//!
//! Saving is asynchronous. A player can return to an area while its chunks
//! are still being written, so readers wait for pending writes at the same
//! positions before asking the storage backend for the chunks.

use super::chunk_state::{Chunk, StagedChunkEnum};
use super::generation_cache::Cache;
use super::{ChunkPos, IOLock};
use crate::ProtoChunk;
use crate::chunk::format::LightContainer;
use crate::chunk::io::LoadedData::Loaded;
use crate::chunk::io::{Dirtiable, FileIO, LoadedData, run_cpu};
use crate::chunk::{ChunkParsingError, ChunkReadingError};
use crate::coordination::GeneratorSnapshot;
use crate::level::Level;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::chunk::ChunkStatus;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use tracing::{debug, error, warn};

/// The result of a disk read or a generation stage.
///
/// A read supplies one chunk and its generator. A generation task returns
/// all the chunks it could modify, including neighbors. A failure identifies
/// the position and stage so the scheduler can rebuild the pending work.
pub enum RecvChunk {
    IO {
        chunk: Chunk,
        generator: Arc<GeneratorSnapshot>,
    },
    MissingCustomBiome(Box<str>),
    Generation(Cache, Arc<GeneratorSnapshot>),
    CallbackUnavailable(Cache, StagedChunkEnum),
    NoiseFailed(
        Cache,
        std::sync::Weak<crate::generation::generator::WorldGenerator>,
    ),
    GenerationFailure {
        pos: ChunkPos,
        stage: StagedChunkEnum,
        error: String,
    },
    UnsupportedVersion {
        pos: ChunkPos,
        error: String,
    },
}

/// Checks if a chunk needs relighting based on the current lighting configuration
/// Returns true if the chunk has uniform lighting (from full/dark mode) but the server
/// is now running in default mode (which needs proper lighting calculation)
fn needs_relighting(chunk: &crate::chunk::ChunkData, config: LightingEngineConfig) -> bool {
    if config != LightingEngineConfig::Default {
        return false;
    }

    // If the chunk says it's already lit, believe it.
    if chunk.light_populated.load(Relaxed) {
        return false;
    }

    let engine = chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Scan for any complex lighting data
    let has_complex_light = engine.sky_light.iter().any(|lc| match lc {
        LightContainer::Full(data) => data.iter().any(|&b| b != 0x00 && b != 0xFF),
        LightContainer::Empty(val) => *val != 0 && *val != 15,
    }) || engine.block_light.iter().any(|lc| match lc {
        LightContainer::Full(data) => data.iter().any(|&b| b != 0x00 && b != 0xFF),
        LightContainer::Empty(val) => *val != 0 && *val != 15,
    });

    // If it has complex light, we don't need to relight.
    !has_complex_light
}

fn load_proto_chunk(chunk: &crate::chunk::ChunkData, generator: &GeneratorSnapshot) -> ProtoChunk {
    ProtoChunk::from_chunk_data(chunk, &generator.generator)
}

/// Rebuilds the stored heightmaps from the blocks. Older builds saved them transposed,
/// and sky light takes `WorldSurface` as the top of each column, so a stale one lets
/// open sky in under roofs.
fn refresh_heightmaps(chunk: &crate::chunk::ChunkData) {
    let rebuilt = chunk.calculate_heightmap();
    let mut stored = chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if stored.same_columns(&rebuilt, chunk.section.min_y) {
        return;
    }
    *stored = rebuilt;
    drop(stored);
    chunk.mark_dirty(true);
    // The persisted cut height was derived from the stale surface.
    crate::lighting::SkyLightHeightMigration::discard_persisted(chunk);
}

fn process_loaded_chunk(
    chunk: Arc<crate::chunk::ChunkData>,
    level: &Level,
    generator: &GeneratorSnapshot,
) -> Chunk {
    let pos = ChunkPos::new(chunk.x, chunk.z);
    level.note_generation_batch(&chunk);
    if chunk.status == ChunkStatus::Full {
        let needs_relight = needs_relighting(&chunk, level.lighting_config);
        if needs_relight {
            debug!(
                "Chunk {pos:?} has uniform lighting, downgrading to Features stage for relighting"
            );

            // Heightmaps come back rebuilt from the blocks, so the relight starts from the
            // real column tops.
            let mut proto = load_proto_chunk(&chunk, generator);

            // Dark, like a freshly generated chunk: the light pass fills the sky above each
            // column top, and anything it does not reach must stay unlit.
            let section_count = proto.light.sky_light.len();
            proto.light.sky_light = (0..section_count)
                .map(|_| LightContainer::new_empty(0))
                .collect();
            proto.light.block_light = (0..section_count)
                .map(|_| LightContainer::new_empty(0))
                .collect();
            proto.stage = StagedChunkEnum::Features;
            Chunk::Proto(Box::new(proto))
        } else {
            refresh_heightmaps(&chunk);
            Chunk::Level(chunk)
        }
    } else {
        let proto = load_proto_chunk(&chunk, generator);
        Chunk::Proto(Box::new(proto))
    }
}

pub async fn io_read_work(
    recv: Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Vec<ChunkPos>>>>,
    send: crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    level: Arc<Level>,
    lock: IOLock,
) {
    debug!("io read thread start");

    loop {
        let batch = {
            let mut lock_rx = recv.lock().await;
            lock_rx.recv().await
        };
        let Some(batch) = batch else {
            break;
        };
        for pos in &batch {
            loop {
                let notified = lock.1.notified();
                if !lock
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(pos)
                {
                    break;
                }
                notified.await;
            }
        }

        let (t_send, mut t_recv) = tokio::sync::mpsc::channel(1000);

        let batch_len = batch.len();
        let level_clone = level.clone();

        let fetch_task = tokio::spawn(async move {
            level_clone
                .chunk_saver
                .fetch_chunks(&level_clone.level_folder, &batch, t_send)
                .await;
        });

        for _ in 0..batch_len {
            let Some(data) = t_recv.recv().await else {
                break;
            };

            let result = match data {
                Loaded(chunk) => {
                    let pos = ChunkPos::new(chunk.x, chunk.z);
                    let level = level.clone();
                    let generator =
                        if matches!(chunk.status, ChunkStatus::Full | ChunkStatus::Empty) {
                            level.world_gen_snapshot()
                        } else {
                            let id = chunk
                                .preserved_tags
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .get_uuid(ProtoChunk::GENERATOR_ID);
                            level.coordinator.generator_for_load(id)
                        };
                    let snapshot = generator.clone();
                    let result =
                        run_cpu(move || process_loaded_chunk(chunk, &level, &snapshot)).await;
                    let received = match result {
                        Ok(chunk) => RecvChunk::IO { chunk, generator },
                        Err(err) => RecvChunk::GenerationFailure {
                            pos,
                            stage: StagedChunkEnum::Empty,
                            error: err.to_string(),
                        },
                    };
                    (pos, received)
                }
                LoadedData::Error((
                    pos,
                    ChunkReadingError::ParsingError(ChunkParsingError::MissingCustomBiome(name)),
                )) => (pos, RecvChunk::MissingCustomBiome(name)),
                LoadedData::Error((pos, err)) if err.is_unsupported_version() => (
                    pos,
                    RecvChunk::UnsupportedVersion {
                        pos,
                        error: err.to_string(),
                    },
                ),
                LoadedData::Missing(pos) | LoadedData::Error((pos, _)) => {
                    let generator = level.world_gen_snapshot();
                    let chunk = Chunk::Proto(Box::new(ProtoChunk::new(
                        pos.x,
                        pos.y,
                        &generator.generator,
                    )));
                    (pos, RecvChunk::IO { chunk, generator })
                }
            };
            if send.send(result).is_err() {
                break;
            }
        }
        let _ = fetch_task.await;
    }
    debug!("io read thread stop");
}

pub(super) fn release_chunk_writes(lock: &IOLock, positions: impl IntoIterator<Item = ChunkPos>) {
    {
        let mut data = lock
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for i in positions {
            match data.entry(i) {
                Entry::Occupied(mut entry) => {
                    let rc = entry.get_mut();
                    if *rc <= 1 {
                        entry.remove();
                    } else {
                        *rc -= 1;
                    }
                }
                Entry::Vacant(_) => {
                    warn!(
                        "io_write: attempted to release missing lock entry for {:?}",
                        i
                    );
                }
            }
        }
    }
    lock.1.notify_waiters();
}

/// How often the writer checks for region files with chunks waiting to be written.
const REGION_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

/// The reservation travels with the message. A failed send, a cancelled
/// write or an early writer exit must wake the same readers as a successful write.
struct WriteReservation {
    lock: IOLock,
    positions: Vec<ChunkPos>,
}

impl Drop for WriteReservation {
    fn drop(&mut self) {
        release_chunk_writes(&self.lock, self.positions.drain(..));
    }
}

enum WriteKind {
    Save(Vec<(ChunkPos, Chunk)>),
    Delete(ChunkPos, tokio::sync::oneshot::Sender<bool>),
}

pub struct ChunkWrite {
    kind: WriteKind,
    reservation: WriteReservation,
}

impl ChunkWrite {
    pub(super) fn save(lock: &IOLock, data: Vec<(ChunkPos, Chunk)>) -> Self {
        let positions = data.iter().map(|(pos, _)| *pos).collect();
        Self {
            kind: WriteKind::Save(data),
            reservation: WriteReservation {
                lock: lock.clone(),
                positions,
            },
        }
    }

    pub(super) fn delete(
        lock: &IOLock,
        pos: ChunkPos,
        reply: tokio::sync::oneshot::Sender<bool>,
    ) -> Self {
        Self {
            kind: WriteKind::Delete(pos, reply),
            reservation: WriteReservation {
                lock: lock.clone(),
                positions: vec![pos],
            },
        }
    }
}

/// The writer processes unload saves and deletions in order. Reads of the
/// same position wait until its last queued write finishes.
pub async fn io_write_work(mut recv: tokio::sync::mpsc::Receiver<ChunkWrite>, level: Arc<Level>) {
    let mut last_flush = Instant::now();
    loop {
        // Shutdown still has to save chunks queued before the sender closes.
        let received = tokio::time::timeout(REGION_FLUSH_INTERVAL, recv.recv()).await;
        if last_flush.elapsed() >= REGION_FLUSH_INTERVAL {
            level.flush_due_regions().await;
            last_flush = Instant::now();
        }
        let ChunkWrite { kind, reservation } = match received {
            Ok(Some(write)) => write,
            Ok(None) => break,
            Err(_) => continue,
        };
        let data = match kind {
            WriteKind::Save(data) => data,
            WriteKind::Delete(pos, reply) => {
                let deleted = level.delete_stored_chunk(pos).await;
                drop(reservation);
                let _ = reply.send(deleted);
                continue;
            }
        };
        let level_for_upgrade = level.clone();
        let upgrade_result = run_cpu(move || {
            let mut vec = Vec::with_capacity(data.len());
            let mut pins = Vec::new();
            for (pos, chunk) in data {
                match chunk {
                    Chunk::Level(chunk) => vec.push((pos, chunk)),
                    Chunk::Proto(chunk) => {
                        if let Some(snapshot) = &chunk.unload_generator {
                            pins.push((
                                chunk.preserved_tags.get_uuid(ProtoChunk::GENERATOR_ID),
                                snapshot.clone(),
                            ));
                        }
                        let mut temp = Chunk::Proto(chunk);
                        temp.upgrade_to_level_chunk(
                            level_for_upgrade.world_gen().dimension(),
                            &level_for_upgrade.lighting_config,
                        );
                        let Chunk::Level(chunk) = temp else { panic!() };
                        vec.push((pos, chunk));
                    }
                }
            }
            (vec, pins)
        })
        .await;
        let upgrade_failed = match upgrade_result {
            Ok((vec, pins)) => {
                if let Err(e) = level.save_terrain_chunks(vec).await {
                    error!("Failed to save chunks: {:?}", e);
                }
                // Failed writes remain in the region's pending map and can be read there.
                for (previous, snapshot) in pins {
                    level.coordinator.replace_partial(previous, Some(snapshot));
                }
                false
            }
            Err(_) => true,
        };

        drop(reservation);

        if upgrade_failed {
            error!("Failed to upgrade chunks for saving");
            break;
        }
    }
}

/// Advances one stage (or a fused chain of single-chunk stages through `end_stage`)
/// using the center chunk's generator snapshot.
///
/// The caller must supply the entire area the stage can write. On success
/// the result returns that area to the scheduler. A panic during generation
/// produces [`RecvChunk::GenerationFailure`] so the scheduler can retry.
pub fn run_generation(
    pos: ChunkPos,
    mut cache: Cache,
    stage: StagedChunkEnum,
    end_stage: StagedChunkEnum,
    level: &Level,
    generator: Arc<GeneratorSnapshot>,
) -> RecvChunk {
    let portal = level.world_portal.load_full();
    let Some(portal_ref) = portal.as_deref() else {
        error!("Chunk generation FAILED at {pos:?} ({stage:?}): World portal is not initialized");
        return RecvChunk::GenerationFailure {
            pos,
            stage,
            error: "World portal is not initialized".to_string(),
        };
    };
    let mut active_stage = stage;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut cur = stage;
        loop {
            active_stage = cur;
            if !cache.advance(
                cur,
                &generator.generator,
                portal_ref,
                &level.lighting_config,
            ) {
                return RecvChunk::NoiseFailed(cache, Arc::downgrade(&generator.generator));
            }
            if cur == StagedChunkEnum::Full
                && let Some(Chunk::Level(chunk)) = cache.chunks.first()
            {
                let id = chunk
                    .preserved_tags
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .child_tags
                    .remove(ProtoChunk::GENERATOR_ID)
                    .and_then(|tag| tag.extract_uuid());
                level.coordinator.replace_partial(id, None);
            }
            if cur >= end_stage
                || generator.generator.requires_guest_callback(cur)
                || level.coordinator.snapshot_changed_for_stage(&generator)
            {
                break;
            }
            let next = StagedChunkEnum::from(cur as u8 + 1);
            if generator.generator.requires_guest_callback(next) {
                break;
            }
            cur = next;
        }
        RecvChunk::Generation(cache, generator)
    }));

    match result {
        Ok(result) => result,
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| {
                    payload
                        .downcast_ref::<String>()
                        .map(std::string::String::as_str)
                })
                .unwrap_or("Unknown panic payload");

            error!("Chunk generation FAILED at {pos:?} ({active_stage:?}): {msg}");

            RecvChunk::GenerationFailure {
                pos,
                stage: active_stage,
                error: msg.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ChunkData;

    #[tokio::test]
    async fn writer_exit_releases_queued_save_and_deletion_on_the_same_chunk() {
        let lock = IOLock::default();
        let pos = ChunkPos::new(0, 0);
        lock.0.lock().unwrap().insert(pos, 2);
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let (reply, result) = tokio::sync::oneshot::channel();
        let chunk = Chunk::Level(ChunkData::empty_sync(0, 0));
        tx.send(ChunkWrite::save(&lock, vec![(pos, chunk)]))
            .await
            .unwrap();
        tx.send(ChunkWrite::delete(&lock, pos, reply))
            .await
            .unwrap();
        let released = lock.1.notified();
        drop(rx);
        assert!(result.await.is_err());
        assert!(!lock.0.lock().unwrap().contains_key(&pos));
        assert!(
            tokio::time::timeout(Duration::from_secs(1), released)
                .await
                .is_ok()
        );
    }

    /// The shape the light pass leaves : open sky as one value per section,
    /// a real array only where the surface crosses.
    fn lit_chunk(light_populated: bool) -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        chunk.light_populated.store(light_populated, Relaxed);
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        light.sky_light = (0..count)
            .map(|i| match i {
                5 => LightContainer::new_filled(7),
                i if i < 5 => LightContainer::Empty(0),
                _ => LightContainer::Empty(15),
            })
            .collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        chunk
    }

    #[test]
    fn a_chunk_that_reports_lit_is_never_relit() {
        assert!(!needs_relighting(
            &lit_chunk(true),
            LightingEngineConfig::Default
        ));
    }

    const ROOF_Y: i32 = 100;

    fn overworld_level() -> (Arc<Level>, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let level = Level::from_root_folder(
            &pumpkin_config::world::LevelConfig::default(),
            dir.path().to_path_buf(),
            42,
            pumpkin_data::dimension::Dimension::OVERWORLD,
        )
        .expect("open test level");
        (level, dir)
    }

    /// A stone roof over empty air, saved with heightmaps that put every column top below
    /// the world, as an older build could leave them.
    fn roofed_chunk_with_stale_heightmaps() -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let mut roof = Vec::new();
        for x in 0..16usize {
            for z in 0..16usize {
                roof.push((x, ROOF_Y, z, pumpkin_data::Block::STONE.default_state.id));
            }
        }
        chunk.set_blocks_batch(roof);
        *chunk
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            crate::chunk::ChunkHeightmaps::default();
        chunk
    }

    /// Both have to hold for the sky under a roof to stay dark: the relight starts unlit,
    /// and it reads the column tops from the blocks, not from the stale heightmaps.
    #[tokio::test]
    async fn a_relit_chunk_preserves_spawns_and_stays_dark_under_its_roof() {
        use crate::chunk_system::generation_cache::Cache;
        use crate::lighting::LightEngine;

        let (level, _dir) = overworld_level();
        let chunk = roofed_chunk_with_stale_heightmaps();
        let count = chunk.section.count;
        // Saved fullbright, so the load path decides to relight it.
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        let chunk = Arc::new(chunk);
        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
        nbt.put_string("id", "minecraft:villager".to_owned());
        *chunk.generation_entities.lock().unwrap() =
            crate::generation::entity::GenerationBatch::new(
                0,
                0,
                0,
                vec![crate::generation::entity::GeneratedEntity {
                    nbt,
                    biome: &pumpkin_data::chunk::Biome::PLAINS,
                    spawn: crate::generation::entity::GenerationSpawn::Structure { finalize: true },
                }],
            );
        let center = process_loaded_chunk(chunk.clone(), &level, &level.world_gen_snapshot());
        assert!(matches!(center, Chunk::Proto(_)), "the chunk was not relit");

        let world_gen = level.world_gen();
        let mut cache = Cache::new(-1, -1, 3);
        let mut center = Some(center);
        for x in -1..=1 {
            for z in -1..=1 {
                if (x, z) == (0, 0) {
                    cache.chunks.push(center.take().expect("one centre"));
                    continue;
                }
                // Roofed too, so no light reaches the centre from the side.
                let mut proto = ProtoChunk::new(x, z, &world_gen);
                for local_x in 0..16 {
                    for local_z in 0..16 {
                        proto.set_block_state(
                            local_x,
                            ROOF_Y,
                            local_z,
                            pumpkin_data::Block::STONE.default_state,
                        );
                    }
                }
                cache.chunks.push(Chunk::Proto(Box::new(proto)));
            }
        }
        LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

        let Chunk::Proto(lit) = &cache.chunks[4] else {
            panic!("the centre is not a proto chunk");
        };
        let sky = |y: i32| {
            let relative = (y - lit.bottom_y() as i32) as usize;
            lit.light.sky_light[relative / 16].get(8, relative % 16, 8)
        };
        assert_eq!(
            sky(ROOF_Y + 1),
            15,
            "the open sky above the roof stayed dark"
        );
        assert_eq!(sky(ROOF_Y - 1), 0, "sky light got in under the roof");
        assert_eq!(sky(0), 0, "sky light got in under the roof");
        cache.chunks[4].get_proto_chunk_mut().stage = StagedChunkEnum::Lighting;
        ProtoChunk::spawn_mobs(
            &mut cache,
            &crate::generation::proto_chunk_test::stage_parity::TestBlockRegistry,
            true,
        );
        cache.chunks[4].upgrade_to_level_chunk(
            &pumpkin_data::dimension::Dimension::OVERWORLD,
            &LightingEngineConfig::Default,
        );
        let Chunk::Level(rebuilt) = &cache.chunks[4] else {
            panic!("the relit chunk was not published");
        };
        let entities = crate::chunk::ChunkEntityData::default();
        let (batch, pending) = chunk.pending_generated_entities(&entities).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].nbt.get_string("id"), Some("minecraft:villager"));
        let (rebuilt_batch, rebuilt_pending) =
            rebuilt.pending_generated_entities(&entities).unwrap();
        assert_eq!(rebuilt_batch, batch);
        assert_eq!(rebuilt_pending.len(), 1);
        assert_eq!(
            rebuilt_pending[0].nbt.get_string("id"),
            Some("minecraft:villager")
        );
        chunk.clear_generated_entities(batch);
        assert!(rebuilt.pending_generated_entities(&entities).is_none());
    }

    /// A lit chunk is not relit, but its stale heightmaps are still rebuilt, saved, and the
    /// cut height derived from them is dropped.
    #[tokio::test]
    async fn a_lit_chunk_gets_its_stale_heightmaps_rebuilt() {
        use crate::chunk::ChunkHeightmapType;
        use crate::lighting::SkyLightHeightMigration;

        let (level, _dir) = overworld_level();
        let chunk = roofed_chunk_with_stale_heightmaps();
        chunk.light_populated.store(true, Relaxed);
        chunk.mark_dirty(false);
        // A cut height persisted while the heightmaps were stale.
        SkyLightHeightMigration::get(&chunk);
        SkyLightHeightMigration::ensure_persisted(&chunk);
        chunk.sky_light_height_cache.store(0, Relaxed);
        assert!(SkyLightHeightMigration::fast_load_flag(&chunk));

        let Chunk::Level(loaded) =
            process_loaded_chunk(Arc::new(chunk), &level, &level.world_gen_snapshot())
        else {
            panic!("a lit chunk must stay a level chunk");
        };
        let min_y = loaded.section.min_y;
        assert_eq!(
            loaded
                .heightmap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(ChunkHeightmapType::WorldSurface, 8, 8, min_y),
            ROOF_Y
        );
        assert!(
            loaded.is_dirty(),
            "the rebuilt heightmaps would never be saved"
        );
        assert!(
            !SkyLightHeightMigration::fast_load_flag(&loaded),
            "the cut height from the stale heightmaps survived"
        );
    }

    #[test]
    fn uniform_sections_alone_do_not_decide_relighting() {
        // Without the flag the scan takes over, and the varied section is what saves the chunk.
        assert!(!needs_relighting(
            &lit_chunk(false),
            LightingEngineConfig::Default
        ));

        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        {
            let mut light = chunk
                .light_engine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
            light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        };
        assert!(needs_relighting(&chunk, LightingEngineConfig::Default));
    }
}
