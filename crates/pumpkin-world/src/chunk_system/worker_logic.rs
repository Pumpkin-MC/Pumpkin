use super::chunk_state::{Chunk, StagedChunkEnum};
use super::generation_cache::Cache;
use super::{ChunkPos, IOLock};
use crate::ProtoChunk;
use crate::chunk::format::LightContainer;
use crate::chunk::io::LoadedData::Loaded;
use crate::chunk::io::{FileIO, LoadedData, run_blocking};
use crate::chunk::palette::BlockPalette;
use crate::level::Level;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::chunk::ChunkStatus;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use tracing::{debug, error, warn};

pub enum RecvChunk {
    IO(Chunk),
    Generation(Cache),
    GenerationFailure {
        pos: ChunkPos,
        stage: StagedChunkEnum,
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

fn process_loaded_chunk(chunk: Arc<crate::chunk::ChunkData>, level: &Level) -> Chunk {
    let pos = ChunkPos::new(chunk.x, chunk.z);
    if chunk.status == ChunkStatus::Full {
        let generator = level.world_gen.load();
        let dimension = generator.dimension();
        let expected_sections = dimension.height as usize / BlockPalette::SIZE;
        let layout_changed =
            chunk.section.min_y != dimension.min_y || chunk.section.count != expected_sections;
        let needs_relight = needs_relighting(&chunk, level.lighting_config);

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

            let mut proto = load_proto_chunk(&chunk, level);

            // Clear all lighting data so the lighting stage computes fresh lighting for the active layout
            let section_count = proto.light.sky_light.len();
            proto.light.sky_light = (0..section_count)
                .map(|_| LightContainer::new_empty(15))
                .collect();
            proto.light.block_light = (0..section_count)
                .map(|_| LightContainer::new_empty(0))
                .collect();
            proto.stage = StagedChunkEnum::Features;
            Chunk::Proto(Box::new(proto))
        } else {
            Chunk::Level(chunk)
        }
    } else {
        let proto = load_proto_chunk(&chunk, level);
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
                    let result = run_blocking(move || process_loaded_chunk(chunk, &level)).await;
                    let received = match result {
                        Ok(processed) => RecvChunk::IO(processed),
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
        let upgrade_result = run_blocking(move || {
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
        cache.advance(
            stage,
            &level.world_gen.load(),
            portal_ref,
            &level.lighting_config,
        );
        cache // Return cache on success
    }));

    match result {
        Ok(cache) => RecvChunk::Generation(cache),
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
    use crate::chunk::{
        ChunkData, ChunkHeightmapType, ChunkHeightmaps, ChunkLight, ChunkSections,
        format::LightContainer,
    };
    use crate::level::Level;
    use crate::tick::scheduler::ChunkTickScheduler;
    use pumpkin_config::world::LevelConfig;
    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex, OnceLock};

    fn make_test_saved_chunk(min_y: i32, height: i32, stone_y: i32) -> Arc<ChunkData> {
        let num_sections = (height / 16) as usize;
        let section = ChunkSections::new(num_sections, min_y);
        section.set_block_absolute_y(0, stone_y, 0, Block::STONE.default_state.id);

        let light = ChunkLight {
            sky_light: (0..num_sections + 2)
                .map(|_| LightContainer::new_filled(15))
                .collect(),
            block_light: (0..num_sections + 2)
                .map(|_| LightContainer::new_filled(0))
                .collect(),
        };

        let mut chunk = ChunkData {
            light_engine: Mutex::new(light),
            section,
            heightmap: Mutex::new(ChunkHeightmaps::default()),
            x: 0,
            z: 0,
            block_ticks: ChunkTickScheduler::default(),
            fluid_ticks: ChunkTickScheduler::default(),
            pending_block_entities: Mutex::default(),
            light_populated: AtomicBool::new(true),
            blending_data: None,
            inhabited_time: 0.into(),
            status: ChunkStatus::Full,
            dirty: AtomicBool::new(false),
            custom_data: Mutex::default(),
            preserved_tags: Mutex::default(),
            structure_spawn_bounds: OnceLock::default(),
        };
        *chunk.heightmap.get_mut().unwrap() = chunk.calculate_heightmap();
        Arc::new(chunk)
    }

    #[tokio::test]
    async fn process_loaded_chunk_preserves_spawning_and_recomputes_heightmaps() {
        let cfg = LevelConfig::default();
        let base_dim = Dimension::OVERWORLD;
        let base_min_y = base_dim.min_y;
        let base_height = base_dim.height;

        let mut tall = base_dim;
        tall.height = 512;
        let tall_min_y = tall.min_y;
        let lvl_tall =
            Level::from_root_folder(&cfg, std::env::temp_dir().join("pumpkin_t_512"), 42, tall);

        let saved = make_test_saved_chunk(base_min_y, base_height, 64);
        let mut p1 = process_loaded_chunk(saved, &lvl_tall);
        assert!(
            matches!(&p1, Chunk::Proto(proto) if proto.stage == StagedChunkEnum::Features && proto.spawning_completed)
        );
        let mut light_cd = Arc::try_unwrap(make_test_saved_chunk(base_min_y, base_height, 64))
            .ok()
            .unwrap();
        light_cd.status = ChunkStatus::Light;
        let p_light = process_loaded_chunk(Arc::new(light_cd), &lvl_tall);
        assert!(
            matches!(&p_light, Chunk::Proto(proto) if proto.stage == StagedChunkEnum::Features && !proto.spawning_completed)
        );
        p1.upgrade_to_level_chunk(&tall_min_y_dim(), &LightingEngineConfig::Default);
        let Chunk::Level(lc1) = p1 else {
            panic!("expected LevelChunk");
        };
        assert_eq!(lc1.section.block_sections.read().unwrap().len(), 32);
        assert_eq!(
            lc1.heightmap.lock().unwrap().get_with_height(
                ChunkHeightmapType::WorldSurface,
                0,
                0,
                tall_min_y,
                (lc1.section.count * 16) as u32
            ),
            64
        );
    }

    fn tall_min_y_dim() -> Dimension {
        let mut d = Dimension::OVERWORLD;
        d.height = 512;
        d
    }

    #[tokio::test]
    async fn process_loaded_chunk_adjusts_section_layout_when_world_height_or_min_y_changes() {
        let cfg = LevelConfig::default();
        let base_dim = Dimension::OVERWORLD;

        let light_saved = make_test_saved_chunk(base_dim.min_y, base_dim.height, 64);
        light_saved.light_engine.lock().unwrap().sky_light[8].set(0, 0, 0, 7);

        let mut short = base_dim.clone();
        short.height = 128;
        let short_min_y = short.min_y;
        let lvl_short = Level::from_root_folder(
            &cfg,
            std::env::temp_dir().join("pumpkin_t_128"),
            42,
            short.clone(),
        );
        let mut p2 = process_loaded_chunk(light_saved, &lvl_short);
        assert!(matches!(&p2, Chunk::Proto(proto) if proto.stage == StagedChunkEnum::Features));
        p2.upgrade_to_level_chunk(&short, &LightingEngineConfig::Default);
        let Chunk::Level(lc2) = p2 else {
            panic!("expected LevelChunk");
        };
        assert_eq!(lc2.section.block_sections.read().unwrap().len(), 8);
        assert_eq!(lc2.light_engine.lock().unwrap().sky_light.len(), 8);
        assert_eq!(
            lc2.light_engine.lock().unwrap().sky_light[7].get(0, 0, 0),
            15
        );
        assert_eq!(
            lc2.heightmap.lock().unwrap().get_with_height(
                ChunkHeightmapType::WorldSurface,
                0,
                0,
                short_min_y,
                (lc2.section.count * 16) as u32
            ),
            short_min_y - 1
        );

        let mut shifted = base_dim;
        shifted.min_y = 0;
        let shifted_min_y = shifted.min_y;
        let lvl_shifted = Level::from_root_folder(
            &cfg,
            std::env::temp_dir().join("pumpkin_t_min0"),
            42,
            shifted.clone(),
        );
        let saved_shifted = make_test_saved_chunk(-64, 384, 64);
        let mut p3 = process_loaded_chunk(saved_shifted, &lvl_shifted);
        p3.upgrade_to_level_chunk(&shifted, &LightingEngineConfig::Default);
        let Chunk::Level(lc3) = p3 else {
            panic!("expected LevelChunk");
        };
        assert_eq!(lc3.section.min_y, 0);
        assert_eq!(lc3.section.block_sections.read().unwrap().len(), 24);
        assert_eq!(
            lc3.section
                .get_block_absolute_y(0, 64, 0)
                .unwrap()
                .to_block_id(),
            Block::STONE.id
        );
        assert_eq!(
            lc3.heightmap.lock().unwrap().get(
                ChunkHeightmapType::WorldSurface,
                0,
                0,
                shifted_min_y
            ),
            64
        );
    }

    #[tokio::test]
    async fn changed_layout_full_chunk_reconstructs_jigsaw_structure_spawn_bounds() {
        use crate::generation::generator::WorldGenerator;
        use pumpkin_data::structures::{Structure, StructureKeys};
        use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

        let cfg = LevelConfig::default();
        let base_dim = Dimension::OVERWORLD;
        let lvl_base = Level::from_root_folder(
            &cfg,
            std::env::temp_dir().join("pumpkin_t_struct_base"),
            42,
            base_dim.clone(),
        );

        let WorldGenerator::Noise(noise_gen) = &**lvl_base.world_gen.load() else {
            panic!("expected Noise generator");
        };

        // Find a chunk intersecting a jigsaw structure with spawn_overrides (e.g. Trial Chambers or Pillager Outpost).
        let mut target_chunk = None;
        'search: for cx in -16..=16 {
            for cz in -16..=16 {
                let refs = ProtoChunk::structure_references_in_chunk(
                    noise_gen,
                    cx,
                    cz,
                    base_dim.min_y,
                    base_dim.height as u16,
                    |key| {
                        matches!(
                            key,
                            StructureKeys::TrialChambers
                                | StructureKeys::PillagerOutpost
                                | StructureKeys::SwampHut
                        ) && !Structure::get(&key).spawn_overrides.is_empty()
                    },
                );
                if let Some((key, col)) = refs.into_iter().next() {
                    let mut guard = col.lock().unwrap();
                    let bb = guard.get_bounding_box();
                    target_chunk = Some((Vector2::new(cx, cz), key, bb));
                    break 'search;
                }
            }
        }
        let (chunk_pos, structure_key, bb) =
            target_chunk.expect("expected a jigsaw/override structure within 16 chunks of origin");

        // Save a Full chunk at the base layout and reload it under a taller 512-block layout.
        let mut saved = Arc::try_unwrap(make_test_saved_chunk(base_dim.min_y, base_dim.height, 64))
            .ok()
            .unwrap();
        saved.x = chunk_pos.x;
        saved.z = chunk_pos.y;
        saved.status = ChunkStatus::Full;

        let mut tall_dim = base_dim;
        tall_dim.height = 512;
        let lvl_tall = Level::from_root_folder(
            &cfg,
            std::env::temp_dir().join("pumpkin_t_struct_tall"),
            42,
            tall_dim.clone(),
        );

        let mut loaded = process_loaded_chunk(Arc::new(saved), &lvl_tall);
        loaded.upgrade_to_level_chunk(&tall_dim, &LightingEngineConfig::Default);
        let Chunk::Level(level_chunk) = loaded else {
            panic!("expected LevelChunk");
        };
        lvl_tall.loaded_chunks.insert(chunk_pos, level_chunk);

        let sample_x = (chunk_pos.x * 16 + 8).clamp(bb.min.x, bb.max.x);
        let sample_z = (chunk_pos.y * 16 + 8).clamp(bb.min.z, bb.max.z);
        let sample_y = i32::midpoint(bb.min.y, bb.max.y);
        let sample_pos = BlockPos::new(sample_x, sample_y, sample_z);

        let found = lvl_tall
            .with_structure_spawn_bounds(&sample_pos, |bounds| {
                bounds.iter().any(|b| b.structure == structure_key)
            })
            .unwrap_or(false);
        assert!(
            found,
            "expected reconstructed spawn bounds for {structure_key:?} at {sample_pos:?} after layout change"
        );
    }
}
