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
    use crate::chunk::{ChunkData, ChunkHeightmapType, ChunkLight, ChunkSections};
    use crate::tick::{ScheduledTick, TickPriority};
    use pumpkin_config::world::LevelConfig;
    use pumpkin_data::{Block, dimension::Dimension, fluid::Fluid};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::position::BlockPos;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64},
    };

    #[tokio::test]
    async fn process_loaded_chunk_adjusts_section_layout_when_world_height_or_min_y_changes() {
        let cfg = LevelConfig::default();
        let base_dim = Dimension::OVERWORLD;
        let mut chunk = ChunkData::empty(0, 0);
        chunk.section = ChunkSections::new(24, -64);
        chunk.set_block_absolute_y(4, 64, 4, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(2, 300, 2, Block::STONE.default_state.id);
        chunk.block_ticks.schedule_tick(
            &ScheduledTick {
                delay: 5,
                priority: TickPriority::High,
                position: BlockPos::new(4, 64, 4),
                value: &Block::STONE,
            },
            0,
        );
        chunk.fluid_ticks.schedule_tick(
            &ScheduledTick {
                delay: 7,
                priority: TickPriority::Low,
                position: BlockPos::new(4, 65, 4),
                value: &Fluid::WATER,
            },
            0,
        );
        let mut custom = NbtCompound::new();
        custom.put_int("k", 123);
        chunk.custom_data = Mutex::new(custom);
        let mut preserved = NbtCompound::new();
        preserved.put_string("p", "ok".into());
        chunk.preserved_tags = Mutex::new(preserved);
        chunk.inhabited_time = AtomicU64::new(9876);
        chunk.light_engine = Mutex::new(ChunkLight {
            sky_light: (0..24).map(|_| LightContainer::new_empty(15)).collect(),
            block_light: (0..24).map(|_| LightContainer::new_empty(0)).collect(),
        });
        chunk.light_populated = AtomicBool::new(true);
        chunk.status = ChunkStatus::Full;
        let saved = Arc::new(chunk);

        let mut tall = base_dim.clone();
        tall.height = 1024;
        let lvl_tall = Level::from_root_folder(
            &cfg,
            std::env::temp_dir().join("pumpkin_t_1024"),
            42,
            tall.clone(),
        );
        let mut p1 = process_loaded_chunk(saved.clone(), &lvl_tall);
        p1.upgrade_to_level_chunk(&tall, &LightingEngineConfig::Default);
        let Chunk::Level(u1) = p1 else { panic!() };
        assert_eq!(
            (
                u1.section.count,
                u1.section.min_y,
                u1.inhabited_time.load(Relaxed)
            ),
            (64, -64, 9876)
        );
        assert_eq!(u1.block_ticks.to_vec()[0].delay, 5);
        assert_eq!(u1.fluid_ticks.to_vec()[0].delay, 7);
        assert_eq!(u1.custom_data.lock().unwrap().get_int("k"), Some(123));
        assert_eq!(
            u1.preserved_tags.lock().unwrap().get_string("p"),
            Some("ok")
        );

        let mut short = base_dim;
        short.height = 128;
        let lvl_short = Level::from_root_folder(
            &cfg,
            std::env::temp_dir().join("pumpkin_t_128"),
            42,
            short.clone(),
        );
        let mut light_saved = ChunkData::empty(0, 0);
        light_saved.section = ChunkSections::new(24, -64);
        light_saved.status = ChunkStatus::Light;
        let Chunk::Proto(light_proto) = process_loaded_chunk(Arc::new(light_saved), &lvl_tall)
        else {
            panic!()
        };
        assert_eq!(light_proto.stage, StagedChunkEnum::Features);
        assert_eq!(light_proto.light.sky_light.len(), 64);
        assert!(
            light_proto
                .light
                .sky_light
                .iter()
                .all(|c| matches!(c, LightContainer::Empty(15)))
        );

        let mut p2 = process_loaded_chunk(saved, &lvl_short);
        p2.upgrade_to_level_chunk(&short, &LightingEngineConfig::Default);
        let Chunk::Level(u2) = p2 else { panic!() };
        assert_eq!(
            u2.heightmap
                .lock()
                .unwrap()
                .get(ChunkHeightmapType::WorldSurface, 2, 2, -64),
            -65
        );
    }
}
