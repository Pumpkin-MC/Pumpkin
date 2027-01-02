//! Viewers share one entity load per chunk. Pairing waits for each viewer's terrain packet.

use crate::{
    entity::player::Player,
    world::{ChunkPos, World, region},
};
use dashmap::mapref::entry::Entry;
use pumpkin_world::level::SyncEntityChunk;
use rustc_hash::FxHashMap;
use std::sync::{Arc, Weak, atomic::Ordering};
use tracing::warn;
use uuid::Uuid;

type ChunkViewers = FxHashMap<Uuid, Weak<Player>>;

#[derive(PartialEq, Eq)]
enum ActivationPhase {
    Reading,
    WaitingForTerrain,
    Activating,
}

pub(in crate::world) struct EntityChunkWatch {
    batch: Arc<()>,
    generation: u64,
    phase: ActivationPhase,
    viewers: ChunkViewers,
}

// Failed reads return no chunk. Only remove watches that still belong to this batch.
struct EntityChunkReads {
    world: Arc<World>,
    batch: Arc<()>,
    positions: Vec<ChunkPos>,
}

impl Drop for EntityChunkReads {
    fn drop(&mut self) {
        for pos in &self.positions {
            self.world.watched_entities.remove_if(pos, |_, watch| {
                watch.phase == ActivationPhase::Reading && Arc::ptr_eq(&watch.batch, &self.batch)
            });
        }
    }
}

impl EntityChunkReads {
    fn subscribe(
        world: &Arc<World>,
        player: &Arc<Player>,
        mut chunks: Vec<ChunkPos>,
    ) -> Option<Self> {
        let mut token = None;
        chunks.retain(|&position| {
            if world
                .level
                .get_entity_chunk_sync(&position)
                .is_some_and(|chunk| chunk.live.load(Ordering::Acquire))
            {
                return false;
            }
            // Check the generation under lock so a late subscriber can't replace a newer read.
            let entry = world.watched_entities.entry(position);
            let Some(generation) = world.level.chunk_watch_generation(&position) else {
                return false;
            };
            let (mut watch, first) = match entry {
                Entry::Occupied(entry) if entry.get().generation == generation => {
                    (entry.into_ref(), false)
                }
                entry => {
                    let batch = token.get_or_insert_with(|| Arc::new(())).clone();
                    (
                        entry.insert(EntityChunkWatch {
                            batch,
                            generation,
                            phase: ActivationPhase::Reading,
                            viewers: ChunkViewers::default(),
                        }),
                        true,
                    )
                }
            };
            watch
                .viewers
                .insert(player.gameprofile.id, Arc::downgrade(player));
            first
        });
        token.map(|batch| Self {
            world: world.clone(),
            batch,
            positions: chunks,
        })
    }

    async fn receive(self) {
        let world = &self.world;
        let chunks = self.positions.clone();
        let mut entity_receiver = world.level.receive_entity_chunks(chunks);
        while let Some((chunk, _)) = entity_receiver.recv().await {
            let Some(chunk) = chunk.upgrade() else {
                continue;
            };
            let pos = ChunkPos::new(chunk.x, chunk.z);
            {
                let Some(mut watch) = world.watched_entities.get_mut(&pos) else {
                    continue;
                };
                if !Arc::ptr_eq(&watch.batch, &self.batch) {
                    continue;
                }
                watch.phase = ActivationPhase::WaitingForTerrain;
            };
            // Register the wait first so a concurrent terrain load can't miss it.
            world.start_activation(pos);
        }
    }
}

struct ChunkActivation {
    world: Arc<World>,
    pos: ChunkPos,
    batch: Arc<()>,
}

impl Drop for ChunkActivation {
    fn drop(&mut self) {
        self.world
            .watched_entities
            .remove_if(&self.pos, |_, watch| Arc::ptr_eq(&watch.batch, &self.batch));
    }
}

impl ChunkActivation {
    async fn run(self, mut waiting: ChunkViewers) {
        let world = &self.world;
        let Some(chunk) = world.level.get_entity_chunk_sync(&self.pos) else {
            return;
        };
        loop {
            world.activate_waiting_players(&chunk, waiting).await;
            let Entry::Occupied(mut entry) = world.watched_entities.entry(self.pos) else {
                return;
            };
            if !Arc::ptr_eq(&entry.get().batch, &self.batch) {
                return;
            }
            if entry.get().viewers.is_empty() || chunk.live.load(Ordering::Acquire) {
                entry.remove();
                return;
            }
            // The first viewer may have left while waiting for a region.
            waiting = std::mem::take(&mut entry.get_mut().viewers);
        }
    }
}

impl World {
    pub(in crate::world) fn spawn_world_entity_chunks(
        self: &Arc<Self>,
        player: &Arc<Player>,
        chunks: Vec<ChunkPos>,
    ) {
        if let Some(reads) = EntityChunkReads::subscribe(self, player, chunks) {
            self.level.spawn_task(reads.receive());
        }
    }

    pub(in crate::world) fn start_activation(self: &Arc<Self>, pos: ChunkPos) {
        if !self.level.is_chunk_watched(&pos) {
            self.watched_entities
                .remove_if(&pos, |_, _| !self.level.is_chunk_watched(&pos));
            return;
        }
        if !self.level.is_chunk_loaded(&pos) {
            return;
        }
        let Some(mut watch) = self.watched_entities.get_mut(&pos) else {
            return;
        };
        if watch.phase != ActivationPhase::WaitingForTerrain {
            return;
        }
        watch.phase = ActivationPhase::Activating;
        let job = ChunkActivation {
            world: self.clone(),
            pos,
            batch: watch.batch.clone(),
        };
        let waiting = std::mem::take(&mut watch.viewers);
        drop(watch);
        self.level.spawn_task(job.run(waiting));
    }

    // A save can hold the activation lock during disk I/O. Wait outside the region, then
    // check that the player still watches the same chunk.
    pub(in crate::world) async fn activate_watched_chunk(
        self: &Arc<Self>,
        player: &Arc<Player>,
        chunk: &SyncEntityChunk,
        position: ChunkPos,
    ) {
        loop {
            let candidate = chunk.clone();
            let result = self
                .run_player_chunk_job(
                    player.clone(),
                    region::PlayerChunks::Watched(position),
                    move |world, player, pairings| {
                        if !world.level.is_chunk_watched(&position)
                            || !player
                                .watched_section
                                .load()
                                .is_within_distance(position.x, position.y)
                        {
                            return false;
                        }
                        if let Some(entities) = world.activate_entity_chunk(&candidate) {
                            for entity in entities {
                                player.try_restore_vehicle(&entity);
                            }
                        } else if candidate.live.load(Ordering::Acquire) {
                            pairings.apply(&player, &world, |_| true);
                        } else {
                            return world.level.read_entity_chunk_sync(&position, |current| {
                                Arc::ptr_eq(current, &candidate)
                            }) == Some(true);
                        }
                        false
                    },
                )
                .await;
            match result {
                Ok(Some(true)) => tokio::select! {
                    () = player.client.await_close_interrupt() => return,
                    () = self.level.cancel_token.cancelled() => return,
                    _guard = chunk.activation_lock.lock() => {}
                },
                Err(error) if !error.is_owner_unavailable() => {
                    warn!("Failed to activate watched entity chunk {position:?}: {error}");
                    return;
                }
                _ => return,
            }
        }
    }

    pub(in crate::world) async fn activate_waiting_players(
        self: &Arc<Self>,
        chunk: &SyncEntityChunk,
        waiting: ChunkViewers,
    ) {
        let position = ChunkPos::new(chunk.x, chunk.z);
        let mut check_contents = waiting.len() > 1;
        for player in waiting.into_values().filter_map(|weak| weak.upgrade()) {
            if !self.level.is_chunk_watched(&position)
                || !player
                    .watched_section
                    .load()
                    .is_within_distance(position.x, position.y)
            {
                continue;
            }
            if chunk.live.load(Ordering::Acquire)
                && !player
                    .chunk_sender
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_chunk_ready(&position)
            {
                continue;
            }
            // Entities added after activation pair with current viewers when tracking starts.
            if check_contents && chunk.live.load(Ordering::Acquire) {
                if !self.entity_tracker.has_tracked_in_chunk(position) {
                    break;
                }
                check_contents = false;
            }
            self.activate_watched_chunk(&player, chunk, position).await;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityBase, ai::test_support};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::{chunk::ChunkData, cylindrical_chunk_iterator::Cylindrical};
    use std::{num::NonZeroU8, time::Duration};

    #[tokio::test]
    async fn simultaneous_watchers_share_one_read_and_one_activation_even_if_the_first_leaves()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (one, _first_peer) = test_support::java_sound_recipient(&server, &world, "First")?;
        let (two, _second_peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
        let pos = one.get_entity().chunk_pos.load();
        for player in [&one, &two] {
            player
                .watched_section
                .store(Cylindrical::new(pos, NonZeroU8::new(3).unwrap()));
            world.level.mark_chunks_as_newly_watched(&[pos]);
        }
        let chunk = world.level.get_entity_chunk(pos).await;
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        world.maintain_regions().await?;
        let route = world.regions().region_at(pos).ok_or("Missing region")?;
        let owner = world.regions().owner(route)?;
        let before = owner.completed_operations();
        let batch = EntityChunkReads::subscribe(&world, &one, vec![pos]).ok_or("Missing read")?;
        assert!(EntityChunkReads::subscribe(&world, &two, vec![pos]).is_none());
        one.watched_section.store(Cylindrical::new(
            ChunkPos::new(1024, 0),
            NonZeroU8::new(3).unwrap(),
        ));
        world.level.mark_chunk_as_not_watched(pos);
        batch.receive().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while world.watched_entities.contains_key(&pos) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(chunk.live_revision().is_some());
        assert!(EntityChunkReads::subscribe(&world, &two, vec![pos]).is_none());
        assert_eq!(owner.completed_operations(), before + 1);
        world.level.mark_chunk_as_not_watched(pos);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_returning_viewer_reloads_entities_evicted_before_terrain_arrives()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
        let pos = ChunkPos::new(4096, 0);
        player
            .watched_section
            .store(Cylindrical::new(pos, NonZeroU8::new(3).unwrap()));
        let read = || EntityChunkReads::subscribe(&world, &player, vec![pos]);
        world.level.mark_chunks_as_newly_watched(&[pos]);
        read().ok_or("Missing first read")?.receive().await;
        assert!(
            world
                .watched_entities
                .get(&pos)
                .is_some_and(|watch| watch.phase == ActivationPhase::WaitingForTerrain)
        );

        // Rewatch the evicted chunk before the old batch releases its watch.
        assert!(world.level.mark_chunk_as_not_watched(pos));
        world.level.clean_entity_chunks([pos]);
        tokio::time::timeout(Duration::from_secs(5), async {
            while world.level.get_entity_chunk_sync(&pos).is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await?;

        world.level.mark_chunks_as_newly_watched(&[pos]);
        let next = read().ok_or("The evicted chunk blocked a fresh read")?;
        assert!(read().is_none());
        next.receive().await;
        let chunk = world
            .level
            .get_entity_chunk_sync(&pos)
            .ok_or("Missing reloaded entity chunk")?;
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
        world.maintain_regions().await?;
        world.activate_generated_entities(pos);
        tokio::time::timeout(Duration::from_secs(5), async {
            while world.watched_entities.contains_key(&pos) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(chunk.live_revision().is_some());
        world.level.mark_chunk_as_not_watched(pos);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_entity_read_can_retry_without_stealing_a_new_watch()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
        let pos = ChunkPos::new(-4, 11);
        let read = || EntityChunkReads::subscribe(&world, &player, vec![pos]);
        world.level.mark_chunks_as_newly_watched(&[pos]);
        let old = read().ok_or("Missing first read")?;
        assert!(world.level.mark_chunk_as_not_watched(pos));
        world.level.mark_chunks_as_newly_watched(&[pos]);
        let next = read().ok_or("Missing new read")?;
        drop(old);
        assert!(read().is_none());
        drop(next);
        assert!(world.watched_entities.is_empty());
        assert!(read().is_some());
        world.level.mark_chunk_as_not_watched(pos);
        server.shutdown().await;
        Ok(())
    }
}
