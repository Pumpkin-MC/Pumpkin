//! Saving, unloading and shutting down a world.
//!
//! Vanilla `ServerLevel.save`.

use crate::world::end::dragon_fight;
use crate::world::{World, saved_chunk_pos};
use pumpkin_data::dimension::Dimension;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::generation::entity::{GeneratedEntity, GenerationSpawn};
use pumpkin_world::level::{ChunkSaveHook, SyncEntityChunk};
use rustc_hash::FxHashSet;
use std::sync::{Arc, Weak};
use tracing::{error, warn};

impl World {
    pub async fn shutdown(&self) -> Result<(), String> {
        // The tick holding this lock may be waiting for the calling handler.
        pumpkin_world::region::RegionDirectory::check_can_drain().map_err(|err| err.to_string())?;
        let drain = self
            .regional_ticks
            .lock()
            .await
            .close()
            .await
            .map_err(|error| format!("Regional tick failed during shutdown: {error}"));
        self.entity_index.clear_explosion_query_cache();
        let save = self.save_for_shutdown().await;
        let close = self.close_storage().await;
        [drain, close, save]
            .into_iter()
            .filter_map(Result::err)
            .reduce(|first, next| format!("{first}. {next}"))
            .map_or(Ok(()), Err)
    }

    pub(crate) async fn save_for_unload(&self) -> Result<(), String> {
        // Hold off the next tick while saving. A failed or cancelled unload
        // leaves the world on the server, so it must still be able to tick.
        let mut ticks = self
            .regional_ticks
            .try_lock()
            .map_err(|_| "Cannot unload a world during its tick")?;
        if ticks.closed {
            return Err("World is already unloading".to_owned());
        }
        ticks.reap(true).await.map_err(|err| err.to_string())?;
        self.save_for_shutdown().await?;
        ticks.closed = true;
        Ok(())
    }

    pub(in crate::world) async fn save_for_shutdown(&self) -> Result<(), String> {
        self.save_forced_chunks().await;
        // A disabled fight has no state to flush. Preserve its unreadable file on unload.
        self.write_dimension_data(true).await
    }

    pub(crate) async fn close_storage(&self) -> Result<(), String> {
        let chunks: Vec<Vector2<i32>> = self
            .block_entities
            .iter()
            .map(|chunk_block_entities| *chunk_block_entities.key())
            .collect();
        for chunk_pos in chunks {
            self.save_block_entities(chunk_pos);
        }

        // Save block POIs to disk.
        let save_result = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .save_all();
        if let Err(e) = save_result {
            error!("Failed to save POI: {e}");
        }

        self.level.close_storage().await
    }

    pub fn attach_level_hooks(self: &Arc<Self>) {
        let hook = Arc::downgrade(self) as Weak<dyn ChunkSaveHook>;
        self.level.chunk_save_hook.store(Arc::new(Some(hook)));
    }

    pub async fn unload(self: &Arc<Self>) {
        let event =
            crate::plugin::api::events::world::world_load::WorldUnloadEvent::new(self.clone());
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire(&server, event).await;
        }
        self.entity_index.clear_explosion_query_cache();
    }

    async fn save_forced_chunks(&self) {
        let forced_chunks = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let folder = self.level.level_folder.dim_folder.clone();
        match tokio::task::spawn_blocking(move || {
            pumpkin_world::world_info::data_files::write_forced_chunks(&folder, forced_chunks)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!("Failed to save forced chunks: {error}"),
            Err(error) => warn!("Failed to save forced chunks: {error}"),
        }
    }

    pub(in crate::world) async fn snapshot_entities(
        &self,
        save_all_entities: bool,
        arena: &[Vector2<i32>],
    ) -> Result<(), String> {
        if !save_all_entities && arena.is_empty() {
            return Ok(());
        }
        let positions: FxHashSet<_> = arena.iter().copied().collect();
        let live_chunks = || {
            if save_all_entities {
                self.level.snapshot_live_entity_chunks()
            } else {
                positions
                    .iter()
                    .filter_map(|pos| {
                        let chunk = self.level.get_entity_chunk_sync(pos)?;
                        let revision = chunk.live_revision()?;
                        Some((*pos, (chunk, revision)))
                    })
                    .collect()
            }
        };
        // A plugin can request a save from inside activation, so waiting for
        // the activating chunk here could wait on the caller itself.
        for attempt in 0..2 {
            let live = live_chunks();
            let entities = self.entities.load_full();
            // A previously dormant chunk may have finished registration
            // between the two reads, even if none of its entities survived.
            if live_chunks().keys().any(|pos| !live.contains_key(pos)) {
                continue;
            }
            let arena_entities;
            let selected = if save_all_entities {
                entities.as_slice()
            } else {
                arena_entities = entities
                    .iter()
                    .filter(|entity| positions.contains(&saved_chunk_pos(entity.as_ref())))
                    .cloned()
                    .collect::<Vec<_>>();
                arena_entities.as_slice()
            };
            if self
                .save_entities_by_chunk(selected, &live, save_all_entities)
                .await?
            {
                return Ok(());
            }
            if attempt == 0 {
                tokio::task::yield_now().await;
            }
        }
        Err("Entity chunks changed during both save attempts".into())
    }

    async fn snapshot_dragon_fight(
        &self,
        save_all_entities: bool,
    ) -> Result<Option<NbtCompound>, String> {
        let Some(mutex) = &self.dragon_fight else {
            self.snapshot_entities(save_all_entities, &[]).await?;
            return Ok(None);
        };
        let lock = || {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        // A crystal removal can invalidate the first snapshot. Retry once for the
        // aborted ritual, but never wait on a plugin that is itself calling save-all.
        for _ in 0..2 {
            let (revision, data, arena) = {
                let fight = lock();
                if fight.arena_updates != 0 {
                    return Err("Dragon arena update in progress".into());
                }
                let arena = if fight.is_respawning() || fight.arena_revision != 0 {
                    fight.arena_chunks().collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                (fight.arena_revision, fight.save(), arena)
            };
            self.snapshot_entities(save_all_entities, &arena).await?;
            if !arena.is_empty() {
                self.level
                    .save_chunk_snapshot(&arena)
                    .await
                    .map_err(|err| format!("Failed to save dragon arena: {err}"))?;
            }
            let mut fight = lock();
            if fight.arena_revision == revision && fight.arena_updates == 0 {
                fight.arena_revision = 0;
                if !fight.is_respawning() {
                    fight.respawn_crystals.clear();
                }
                return Ok(Some(data));
            }
        }
        Err("Dragon arena changed during save".into())
    }

    pub(in crate::world) async fn save_dimension_data(
        &self,
        save_all_entities: bool,
    ) -> Result<(), String> {
        self.write_dimension_data(save_all_entities).await?;
        if self.dragon_fight.is_none()
            && self.dimension.minecraft_name == Dimension::THE_END.minecraft_name
        {
            return Err("Dragon fight disabled because its save could not be loaded".into());
        }
        Ok(())
    }

    async fn write_dimension_data(&self, save_all_entities: bool) -> Result<(), String> {
        let _save_guard = self.dimension_data_save_lock.lock().await;
        let raids_data = {
            let _raids_tick = self
                .raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .to_save_data()
        };
        let snapshot = self.snapshot_dragon_fight(save_all_entities).await;
        let folder = self.level.level_folder.dim_folder.clone();
        tokio::task::spawn_blocking(move || {
            let raids = pumpkin_world::world_info::data_files::write_raids(&folder, &raids_data)
                .map_err(|err| format!("Failed to save raids: {err}"));
            if let Some(data) = snapshot? {
                pumpkin_world::world_info::data_files::write_saved_data(
                    &folder,
                    dragon_fight::SAVE_FILE,
                    data,
                )
                .map_err(|err| format!("Failed to save dragon fight: {err}"))?;
            }
            raids
        })
        .await
        .map_err(|err| format!("Dimension save task failed: {err}"))?
    }

    pub async fn save(&self) -> Result<(), String> {
        self.save_forced_chunks().await;
        let result = self.save_dimension_data(true).await;

        let chunks: Vec<Vector2<i32>> = self
            .block_entities
            .iter()
            .map(|chunk_block_entities| *chunk_block_entities.key())
            .collect();
        for chunk_pos in chunks {
            self.save_block_entities(chunk_pos);
        }

        if let Ok(mut portal_poi) = self.portal_poi.try_lock()
            && let Err(error) = portal_poi.save_all()
        {
            error!("Failed to save POI: {error}");
        }

        let custom_result = {
            let custom_data = self
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if custom_data.is_empty() {
                Ok(())
            } else {
                let custom_data_path = self
                    .level
                    .level_folder
                    .root_folder
                    .join("pumpkin_custom_data.nbt");
                pumpkin_nbt::Nbt::from(custom_data.clone())
                    .try_write()
                    .map_err(|e| format!("Failed to serialize world custom data: {e}"))
                    .and_then(|bytes| {
                        std::fs::write(custom_data_path, bytes)
                            .map_err(|e| format!("Failed to save world custom data: {e}"))
                    })
            }
        };

        self.level
            .should_save
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.level.level_channel.notify();

        if let Err(err) = &custom_result {
            error!("{err}");
        }
        result?;
        custom_result?;
        let save_event = crate::plugin::api::events::world::world_save::WorldSaveEvent::new(
            format!("{:?}", self.dimension),
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire(&server, save_event).await;
        }
        Ok(())
    }

    pub(crate) fn save_scoreboard(&self) -> std::io::Result<()> {
        if self.dimension != Dimension::OVERWORLD {
            return Ok(());
        }
        let Some(server) = self.server.upgrade() else {
            return Ok(());
        };
        let root = &self.level.level_folder.root_folder;
        if *root != server.basic_config.get_world_path() {
            return Ok(());
        }
        let _save = self
            .scoreboard_save
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = self
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        snapshot.save(root)
    }
}

impl ChunkSaveHook for World {
    fn before_chunk_save(&self, chunk: &ChunkData, unloading: bool) {
        self.sync_block_entities_to_chunk(chunk, unloading);
    }

    fn finalize_generation(
        self: Arc<Self>,
        chunk: &SyncEntityChunk,
        generated: Vec<GeneratedEntity>,
    ) -> std::io::Result<Vec<NbtCompound>> {
        self.prepare_generated_entities(chunk, generated)
            .map(|prepared| {
                let (kind, entity) = prepared.ok_or_else(|| {
                    std::io::Error::other(format!(
                        "Invalid generated entity in chunk ({}, {})",
                        chunk.x, chunk.z
                    ))
                })?;
                // The world has stopped. Save new mounts and riders without registering them.
                let root = entity
                    .get_mob()
                    .and_then(|mob| mob.get_mob_entity().take_pending_vehicle())
                    .filter(|mount| {
                        self.get_entity_by_id(mount.get_entity().entity_id)
                            .is_none()
                    });
                if let Some(mount) = &root {
                    mount
                        .get_entity()
                        .add_passenger_silently(mount.clone(), entity.clone());
                }
                for vehicle in root.iter().chain(std::iter::once(&entity)) {
                    if let Some(mob) = vehicle.get_mob() {
                        for rider in mob.get_mob_entity().take_pending_riders() {
                            vehicle
                                .get_entity()
                                .add_passenger_silently(vehicle.clone(), rider);
                        }
                    }
                }
                let mut record = NbtCompound::new();
                root.as_ref().unwrap_or(&entity).write_nbt(&mut record);
                // Defer the cancellable event until activation, even for a mounted spawn.
                if matches!(kind, GenerationSpawn::Structure { .. }) {
                    record.put_uuid(
                        Self::PENDING_STRUCTURE_SPAWN,
                        entity.get_entity().entity_uuid,
                    );
                }
                Ok(record)
            })
            .collect()
    }

    fn before_world_save(&self) {
        if let Err(error) = self.save_scoreboard() {
            warn!("Failed to save scoreboard: {error}");
        }
    }
}
