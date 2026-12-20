use super::chunk_state::{Chunk, StagedChunkEnum};
use super::generation_cache::Cache;
use super::{ChunkPos, IOLock};
use crate::ProtoChunk;
use crate::chunk::format::LightContainer;
use crate::chunk::io::LoadedData::Loaded;
use crate::chunk::io::{Dirtiable, FileIO, LoadedData, run_cpu};
use crate::chunk::palette::BlockPalette;
use crate::chunk::{ChunkParsingError, ChunkReadingError};
use crate::level::Level;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::chunk::ChunkStatus;
use pumpkin_data::dimension::Dimension;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use tracing::{debug, error, warn};

pub enum RecvChunk {
    IO(Chunk),
    MissingCustomBiome(Box<str>),
    Generation(Cache),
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

fn load_proto_chunk(chunk: &crate::chunk::ChunkData, level: &Level) -> ProtoChunk {
    ProtoChunk::from_chunk_data(chunk, &level.world_gen.load())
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
    if stored.same_columns(
        &rebuilt,
        chunk.section.min_y,
        (chunk.section.count * 16) as u32,
    ) {
        return;
    }
    *stored = rebuilt;
    drop(stored);
    chunk.mark_dirty(true);
    // The persisted cut height was derived from the stale surface.
    crate::lighting::SkyLightHeightMigration::discard_persisted(chunk);
}

/// Refuses a saved chunk whose vertical span is not contained in the active dimension.
/// Rebuilding it would copy only the overlap, so a later save would permanently discard
/// the blocks and ticks outside it. This applies to every status, not only `Full`.
fn ensure_layout_within_active_span(
    chunk: &crate::chunk::ChunkData,
    dimension: &Dimension,
) -> Result<(), String> {
    let expected_sections = dimension.height as usize / BlockPalette::SIZE;
    if chunk.section.min_y == dimension.min_y && chunk.section.count == expected_sections {
        return Ok(());
    }
    let saved_bottom = chunk.section.min_y;
    let saved_height = i32::try_from(chunk.section.count.saturating_mul(16)).unwrap_or(i32::MAX);
    let saved_top = saved_bottom.saturating_add(saved_height);
    let active_bottom = dimension.min_y;
    let active_top = active_bottom.saturating_add(dimension.height);
    if saved_bottom < active_bottom || saved_top > active_top {
        return Err(format!(
            "Chunk ({}, {}) vertical layout (y {saved_bottom}..{saved_top}) extends outside active dimension (y {active_bottom}..{active_top}); refusing lossy rebuild",
            chunk.x, chunk.z
        ));
    }
    Ok(())
}

fn process_loaded_chunk(
    chunk: Arc<crate::chunk::ChunkData>,
    level: &Level,
) -> Result<Chunk, String> {
    let pos = ChunkPos::new(chunk.x, chunk.z);
    ensure_layout_within_active_span(&chunk, level.world_gen.load().dimension())?;
    if chunk.status == ChunkStatus::Full {
        let generator = level.world_gen.load();
        let dimension = generator.dimension();
        let expected_sections = dimension.height as usize / BlockPalette::SIZE;
        let layout_changed =
            chunk.section.min_y != dimension.min_y || chunk.section.count != expected_sections;
        let needs_relight = needs_relighting(&chunk, level.lighting_config);

        if layout_changed {
            // Only copy the overlap into the active span. If the saved chunk extends
            // outside that span, rebuilding would drop blocks and a later save would
            // permanently discard them. Refuse instead of authorizing a silent lossy rewrite.
            let saved_bottom = chunk.section.min_y;
            let saved_height =
                i32::try_from(chunk.section.count.saturating_mul(16)).unwrap_or(i32::MAX);
            let saved_top = saved_bottom.saturating_add(saved_height);
            let active_bottom = dimension.min_y;
            let active_top = active_bottom.saturating_add(dimension.height);
            if saved_bottom < active_bottom || saved_top > active_top {
                return Err(format!(
                    "Chunk {pos:?} vertical layout (y {saved_bottom}..{saved_top}) extends outside active dimension (y {active_bottom}..{active_top}); refusing lossy rebuild"
                ));
            }
        }

        if needs_relight || layout_changed {
            if layout_changed {
                debug!(
                    "Chunk {pos:?} vertical layout ({}..+{} sections) differs from active dimension ({}..+{} sections), rebuilding layout",
                    chunk.section.min_y, chunk.section.count, dimension.min_y, expected_sections,
                );
            } else {
                debug!(
                    "Chunk {pos:?} has uniform lighting, downgrading to Features stage for relighting"
                );
            }

            // Heightmaps come back rebuilt from the blocks, so the relight starts from the
            // real column tops.
            let mut proto = load_proto_chunk(&chunk, level);

            // Full saves do not carry proto structure maps. from_chunk_data only rebuilds
            // them for mid-generation stages (StructureStart..Features). Without a rebuild
            // here, the Features→Level conversion can cache empty structure spawn bounds
            // (has_structure_data stays true when the layout did not change).
            if proto.has_structure_data
                && proto.structure_starts.is_empty()
                && proto.structure_references.is_empty()
            {
                // Reconstruction helpers require Biomes then StructureStart; they advance
                // the stage themselves. Features is restored after for the relight path.
                proto.stage = StagedChunkEnum::Biomes;
                generator.with_structure_context(|ctx| {
                    proto.set_structure_starts_in(ctx);
                });
                generator.with_structure_context(|ctx| {
                    proto.set_structure_references_in(ctx);
                });
            }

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
            Ok(Chunk::Proto(Box::new(proto)))
        } else {
            refresh_heightmaps(&chunk);
            Ok(Chunk::Level(chunk))
        }
    } else {
        let proto = load_proto_chunk(&chunk, level);
        Ok(Chunk::Proto(Box::new(proto)))
    }
}

#[expect(clippy::too_many_lines)]
pub async fn io_read_work(
    recv: Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Vec<ChunkPos>>>>,
    send: crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    level: Arc<Level>,
    lock: IOLock,
) {
    debug!("io read thread start");

    // Cleaner loop and async recv
    loop {
        let batch = {
            let mut lock_rx = recv.lock().await;
            lock_rx.recv().await
        };
        let Some(batch) = batch else {
            break;
        };
        for pos in &batch {
            // Lock handling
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

            match data {
                Loaded(chunk) => {
                    let pos = ChunkPos::new(chunk.x, chunk.z);
                    let level = level.clone();
                    let result = run_cpu(move || process_loaded_chunk(chunk, &level)).await;
                    let received = match result {
                        Ok(Ok(processed)) => RecvChunk::IO(processed),
                        Ok(Err(err)) => RecvChunk::UnsupportedVersion { pos, error: err },
                        Err(err) => RecvChunk::GenerationFailure {
                            pos,
                            stage: StagedChunkEnum::Empty,
                            error: err.to_string(),
                        },
                    };
                    if send.send((pos, received)).is_err() {
                        break;
                    }
                }
                LoadedData::Error((
                    pos,
                    ChunkReadingError::ParsingError(ChunkParsingError::MissingCustomBiome(name)),
                )) => {
                    if send
                        .send((pos, RecvChunk::MissingCustomBiome(name)))
                        .is_err()
                    {
                        break;
                    }
                }
                LoadedData::Error((pos, err)) if err.is_unsupported_chunk_version() => {
                    if send
                        .send((
                            pos,
                            RecvChunk::UnsupportedVersion {
                                pos,
                                error: err.to_string(),
                            },
                        ))
                        .is_err()
                    {
                        break;
                    }
                }
                LoadedData::Missing(pos) | LoadedData::Error((pos, _)) => {
                    if send
                        .send((
                            pos,
                            RecvChunk::IO(Chunk::Proto(Box::new(ProtoChunk::new(
                                pos.x,
                                pos.y,
                                &level.world_gen.load(),
                            )))),
                        ))
                        .is_err()
                    {
                        break;
                    }
                }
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

pub async fn io_write_work(
    mut recv: tokio::sync::mpsc::Receiver<Vec<(ChunkPos, Chunk)>>,
    level: Arc<Level>,
    lock: IOLock,
) {
    let mut last_flush = Instant::now();
    loop {
        // Don't check cancel_token here (keep saving chunks)
        let received = tokio::time::timeout(REGION_FLUSH_INTERVAL, recv.recv()).await;
        if last_flush.elapsed() >= REGION_FLUSH_INTERVAL {
            level.flush_due_regions().await;
            last_flush = Instant::now();
        }
        let data = match received {
            Ok(Some(data)) => data,
            Ok(None) => break,
            Err(_) => continue,
        };
        // debug!("io write thread receive chunks size {}", data.len());
        let positions = data.iter().map(|(pos, _)| *pos).collect::<Vec<_>>();
        let level_for_upgrade = level.clone();
        let upgrade_result = run_cpu(move || {
            let mut vec = Vec::with_capacity(data.len());
            for (pos, chunk) in data {
                match chunk {
                    Chunk::Level(chunk) => vec.push((pos, chunk)),
                    Chunk::Proto(chunk) => {
                        let mut temp = Chunk::Proto(chunk);
                        temp.upgrade_to_level_chunk(
                            level_for_upgrade.world_gen.load().dimension(),
                            &level_for_upgrade.lighting_config,
                        );
                        let Chunk::Level(chunk) = temp else { panic!() };
                        vec.push((pos, chunk));
                    }
                }
            }
            vec
        })
        .await;
        let upgrade_failed = match upgrade_result {
            Ok(vec) => {
                if let Err(e) = level
                    .chunk_saver
                    .save_chunks(&level.level_folder, vec)
                    .await
                {
                    error!("Failed to save chunks: {:?}", e);
                }
                false
            }
            Err(_) => true,
        };

        release_chunk_writes(&lock, positions);

        if upgrade_failed {
            error!("Failed to upgrade chunks for saving");
            break;
        }
    }
}

pub fn run_generation(
    pos: ChunkPos,
    mut cache: Cache,
    stage: StagedChunkEnum,
    level: &Level,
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
    // Run generation with panic catching
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let generator = level.world_gen.load();
        if cache.advance(stage, &generator, portal_ref, &level.lighting_config) {
            RecvChunk::Generation(cache)
        } else {
            RecvChunk::NoiseFailed(cache, Arc::downgrade(&generator))
        }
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

            error!("Chunk generation FAILED at {pos:?} ({stage:?}): {msg}");

            RecvChunk::GenerationFailure {
                pos,
                stage,
                error: msg.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ChunkData;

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

    fn overworld_level(seed: i64) -> (Arc<Level>, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let level = Level::from_root_folder(
            &pumpkin_config::world::LevelConfig::default(),
            dir.path().to_path_buf(),
            seed,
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
    async fn a_relit_chunk_stays_dark_under_its_roof() {
        use crate::chunk_system::generation_cache::Cache;
        use crate::lighting::LightEngine;

        let (level, _dir) = overworld_level(42);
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
        let center = process_loaded_chunk(Arc::new(chunk), &level).expect("load");
        assert!(matches!(center, Chunk::Proto(_)), "the chunk was not relit");

        let world_gen = level.world_gen.load();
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
            let relative = (y - lit.bottom_y()) as usize;
            lit.light.sky_light[relative / 16].get(8, relative % 16, 8)
        };
        assert_eq!(
            sky(ROOF_Y + 1),
            15,
            "the open sky above the roof stayed dark"
        );
        assert_eq!(sky(ROOF_Y - 1), 0, "sky light got in under the roof");
        assert_eq!(sky(0), 0, "sky light got in under the roof");
    }

    /// A lit chunk is not relit, but its stale heightmaps are still rebuilt, saved, and the
    /// cut height derived from them is dropped.
    #[tokio::test]
    async fn a_lit_chunk_gets_its_stale_heightmaps_rebuilt() {
        use crate::chunk::ChunkHeightmapType;
        use crate::lighting::SkyLightHeightMigration;

        let (level, _dir) = overworld_level(42);
        let chunk = roofed_chunk_with_stale_heightmaps();
        chunk.light_populated.store(true, Relaxed);
        chunk.mark_dirty(false);
        // A cut height persisted while the heightmaps were stale.
        SkyLightHeightMigration::get(&chunk);
        SkyLightHeightMigration::ensure_persisted(&chunk);
        chunk.sky_light_height_cache.store(0, Relaxed);
        assert!(SkyLightHeightMigration::fast_load_flag(&chunk));

        let Chunk::Level(loaded) = process_loaded_chunk(Arc::new(chunk), &level).expect("load")
        else {
            panic!("a lit chunk must stay a level chunk");
        };
        let min_y = loaded.section.min_y;
        assert_eq!(
            loaded
                .heightmap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_with_height(
                    ChunkHeightmapType::WorldSurface,
                    8,
                    8,
                    min_y,
                    (loaded.section.count * 16) as u32,
                ),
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

    #[tokio::test]
    async fn relighting_a_saved_full_chunk_rebuilds_structure_spawn_bounds() {
        use crate::chunk::ChunkData;
        use crate::chunk_system::chunk_state::Chunk;
        use crate::generation::generator::WorldGenerator;
        use pumpkin_config::lighting::LightingEngineConfig;
        use pumpkin_data::structures::StructureKeys;
        use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

        let seed = 1_782_124_772_053_846_960;
        let (level, _dir) = overworld_level(seed);
        let world_gen = level.world_gen.load();
        let WorldGenerator::Noise(generator) = &**world_gen else {
            unreachable!()
        };

        // This chunk contains the far edge of a monument starting at (-553, 173).
        let mut proto = ProtoChunk::new(-553, 174, &world_gen);
        proto.step_to_biomes(generator);
        proto.set_structure_starts(generator);
        proto.set_structure_references(generator);
        assert!(proto.has_structure(StructureKeys::Monument));
        proto.stage = StagedChunkEnum::Full;

        let mut before = Chunk::Proto(Box::new(proto));
        before.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(before) = before else {
            unreachable!()
        };
        before.light_populated.store(false, Relaxed);
        level
            .loaded_chunks
            .insert(Vector2::new(-553, 174), before.clone());

        let position = BlockPos::new(-553 * 16, 0, 174 * 16);
        let before_bounds = level
            .with_structure_spawn_bounds(&position, |bounds| {
                bounds
                    .iter()
                    .map(|bound| (bound.structure, bound.bounding_box, bound.pieces.to_vec()))
                    .collect::<Vec<_>>()
            })
            .expect("chunk is loaded");
        assert!(
            before_bounds
                .iter()
                .any(|(structure, _, _)| *structure == StructureKeys::Monument),
            "fixture must include non-empty monument spawn bounds"
        );

        // Exercise the real chunk codec so transient proto maps and caches are discarded.
        let bytes = before.internal_to_pump_bytes().expect("save full chunk");
        let loaded = ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(-553, 174))
            .expect("reload full chunk");
        assert_eq!(loaded.status, ChunkStatus::Full);
        assert!(needs_relighting(&loaded, LightingEngineConfig::Default));

        use crate::chunk_system::generation_cache::Cache;
        use crate::lighting::LightEngine;

        let relighting =
            process_loaded_chunk(Arc::new(loaded), &level).expect("process loaded chunk");
        assert!(matches!(
            &relighting,
            Chunk::Proto(proto) if proto.stage == StagedChunkEnum::Features
        ));

        // Run the real lighting stage with the target chunk at cache index 4.
        let mut cache = Cache::new(-554, 173, 3);
        let mut center = Some(relighting);
        for x in -1..=1 {
            for z in -1..=1 {
                if (x, z) == (0, 0) {
                    cache.chunks.push(center.take().expect("one centre chunk"));
                } else {
                    cache.chunks.push(Chunk::Proto(Box::new(ProtoChunk::new(
                        -553 + x,
                        174 + z,
                        &world_gen,
                    ))));
                }
            }
        }
        LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

        let mut relighting = cache.chunks.remove(4);
        assert!(matches!(
            &relighting,
            Chunk::Proto(proto) if proto.stage == StagedChunkEnum::Features
        ));
        relighting.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(after) = relighting else {
            unreachable!()
        };
        level.loaded_chunks.insert(Vector2::new(-553, 174), after);

        let after_bounds = level
            .with_structure_spawn_bounds(&position, |bounds| {
                bounds
                    .iter()
                    .map(|bound| (bound.structure, bound.bounding_box, bound.pieces.to_vec()))
                    .collect::<Vec<_>>()
            })
            .expect("chunk is loaded");
        assert_eq!(after_bounds, before_bounds);
    }

    #[tokio::test]
    async fn lit_chunk_with_light_only_top_section_stays_level() {
        use crate::chunk::format::anvil::WORLD_DATA_VERSION;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_nbt::tag::NbtTag;

        fn block_section(y: i32) -> NbtCompound {
            let mut air = NbtCompound::new();
            air.put_string("Name", "minecraft:air".to_string());
            let mut stone = NbtCompound::new();
            stone.put_string("Name", "minecraft:stone".to_string());

            let mut block_states = NbtCompound::new();
            block_states.put(
                "palette",
                NbtTag::List(vec![NbtTag::Compound(air), NbtTag::Compound(stone)]),
            );
            block_states.put("data", NbtTag::LongArray(vec![1i64; 256]));

            let mut biomes = NbtCompound::new();
            biomes.put(
                "palette",
                NbtTag::List(vec![NbtTag::String("minecraft:plains".into())]),
            );

            let mut section = NbtCompound::new();
            section.put_int("Y", y);
            section.put("block_states", NbtTag::Compound(block_states));
            section.put("biomes", NbtTag::Compound(biomes));
            section.put(
                "BlockLight",
                NbtTag::ByteArray(vec![7i8; LightContainer::ARRAY_SIZE].into_boxed_slice()),
            );
            section.put(
                "SkyLight",
                NbtTag::ByteArray(vec![15i8; LightContainer::ARRAY_SIZE].into_boxed_slice()),
            );
            section
        }

        let (level, _dir) = overworld_level(42);
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", WORLD_DATA_VERSION);
        root.put_int("xPos", 0);
        root.put_int("zPos", 0);
        root.put_int("yPos", -4);
        root.put_string("Status", "minecraft:full".to_string());
        root.put_bool("isLightOn", true);

        let mut sections = Vec::new();
        for y in -4..=19 {
            sections.push(NbtTag::Compound(block_section(y)));
        }
        let mut light_only = NbtCompound::new();
        light_only.put_int("Y", 20);
        light_only.put(
            "SkyLight",
            NbtTag::ByteArray(vec![-1i8; LightContainer::ARRAY_SIZE].into_boxed_slice()),
        );
        sections.push(NbtTag::Compound(light_only));
        root.put("sections", NbtTag::List(sections));

        let bytes = pumpkin_nbt::Nbt::new(String::new(), root).write();
        let chunk = Arc::new(
            crate::chunk::ChunkData::internal_from_bytes(
                &bytes,
                pumpkin_util::math::vector2::Vector2::new(0, 0),
            )
            .expect("decode saved chunk with light-only top section"),
        );

        assert_eq!(chunk.section.count, 24);
        assert_eq!(chunk.status, ChunkStatus::Full);
        assert!(chunk.light_populated.load(Relaxed));

        let Chunk::Level(loaded) = process_loaded_chunk(chunk, &level).expect("load chunk") else {
            panic!("lit chunk with matching block layout must stay a level chunk");
        };
        let sky = loaded
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sky_light
            .iter()
            .map(|light| light.get(0, 0, 0))
            .collect::<Vec<_>>();
        assert!(sky.iter().any(|&level| level != 0));
    }
}
