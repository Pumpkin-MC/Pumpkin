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
    use crate::chunk::{ChunkData, ChunkLight, ChunkSections};
    use pumpkin_config::world::LevelConfig;
    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    fn make_full_chunk(min_y: i32, num_sections: usize) -> Arc<ChunkData> {
        let mut chunk = ChunkData::empty(0, 0);
        chunk.section = ChunkSections::new(num_sections, min_y);
        chunk.set_block_absolute_y(4, 64, 4, Block::STONE.default_state.id);
        chunk.light_engine = Mutex::new(ChunkLight {
            sky_light: (0..num_sections)
                .map(|_| LightContainer::new_empty(15))
                .collect(),
            block_light: (0..num_sections)
                .map(|_| LightContainer::new_empty(0))
                .collect(),
        });
        chunk.light_populated = AtomicBool::new(true);
        chunk.status = ChunkStatus::Full;
        Arc::new(chunk)
    }

    #[tokio::test]
    async fn process_loaded_chunk_adjusts_section_layout_when_world_height_or_min_y_changes() {
        let level_config = LevelConfig::default();
        let base_dim = Dimension::OVERWORLD;
        let saved_chunk = make_full_chunk(-64, 24);

        // 1. Matching 384-high dimension keeps full chunk as Chunk::Level with 24 sections.
        let level_384 = Level::from_root_folder(
            &level_config,
            std::env::temp_dir().join("pumpkin_test_height_384"),
            42,
            base_dim.clone(),
        );
        match process_loaded_chunk(saved_chunk.clone(), &level_384) {
            Chunk::Level(c) => {
                assert_eq!(c.section.count, 24);
                assert_eq!(c.section.min_y, -64);
            }
            Chunk::Proto(_) => panic!("expected matching full chunk to stay Chunk::Level"),
        }

        // 2. Expanding height from 384 (24 sections) to 1024 (64 sections) rebuilds layout.
        let mut tall_dim = base_dim.clone();
        tall_dim.height = 1024;
        let level_1024 = Level::from_root_folder(
            &level_config,
            std::env::temp_dir().join("pumpkin_test_height_1024"),
            42,
            tall_dim.clone(),
        );
        let mut processed = process_loaded_chunk(saved_chunk.clone(), &level_1024);
        match &processed {
            Chunk::Proto(proto) => {
                assert_eq!(proto.stage, StagedChunkEnum::Features);
                assert_eq!(proto.light.sky_light.len(), 64);
            }
            Chunk::Level(_) => {
                panic!("expected resized full chunk to downgrade for layout rebuild")
            }
        }
        processed.upgrade_to_level_chunk(&tall_dim, &LightingEngineConfig::Default);
        match processed {
            Chunk::Level(upgraded) => {
                assert_eq!(upgraded.section.count, 64);
                assert_eq!(upgraded.section.min_y, -64);
                assert_eq!(
                    upgraded.section.get_block_absolute_y(4, 64, 4),
                    Some(Block::STONE.default_state.id)
                );
                assert_eq!(
                    upgraded.section.get_block_absolute_y(4, 500, 4),
                    Some(Block::AIR.default_state.id)
                );
            }
            Chunk::Proto(_) => panic!("expected upgraded chunk to be Chunk::Level"),
        }

        // 3. Lowering min_y from -64 to -128 (height 448, 28 sections) preserves world-Y blocks.
        let mut deeper_dim = base_dim;
        deeper_dim.min_y = -128;
        deeper_dim.height = 448;
        let level_deeper = Level::from_root_folder(
            &level_config,
            std::env::temp_dir().join("pumpkin_test_min_y_128"),
            42,
            deeper_dim.clone(),
        );
        let mut processed_deeper = process_loaded_chunk(saved_chunk, &level_deeper);
        assert!(matches!(processed_deeper, Chunk::Proto(_)));
        processed_deeper.upgrade_to_level_chunk(&deeper_dim, &LightingEngineConfig::Default);
        match processed_deeper {
            Chunk::Level(upgraded) => {
                assert_eq!(upgraded.section.count, 28);
                assert_eq!(upgraded.section.min_y, -128);
                assert_eq!(
                    upgraded.section.get_block_absolute_y(4, 64, 4),
                    Some(Block::STONE.default_state.id)
                );
                assert_eq!(
                    upgraded.section.get_block_absolute_y(4, -100, 4),
                    Some(Block::AIR.default_state.id)
                );
            }
            Chunk::Proto(_) => panic!("expected upgraded chunk to be Chunk::Level"),
        }
    }
}
