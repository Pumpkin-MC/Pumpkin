use super::{ChunkSend, ClientPlatform, EntityBase, JavaMinecraftVersion, Player, Vector2, World};
use crate::{net::DeliveryFailure, world::region::PlayerChunks};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Instant,
};
use tracing::warn;

impl Player {
    pub(super) fn prepare_chunk_batch(
        &self,
        world: &Arc<World>,
    ) -> Option<crate::net::chunk_sender::PreparedBatch> {
        let version = match self.client.as_ref() {
            ClientPlatform::Java(client) => client.version.load(),
            ClientPlatform::Bedrock(_) => JavaMinecraftVersion::V_1_20_2,
            ClientPlatform::SimulatedPlayer(_) => return None,
        };
        let mut sender = self.chunk_sender.try_lock().ok()?;
        // A transfer may have reset the sender for a different world.
        if !Arc::ptr_eq(&self.get_entity().world.load(), world) {
            return None;
        }
        sender.prepare_batch(
            &world.level,
            self.get_entity().chunk_pos.load(),
            self.watched_section.load().view_distance,
            self.chunk_send_epoch.load(Ordering::Relaxed),
            version,
        )
    }

    pub(super) fn send_pending_chunks(&self, world: &Arc<World>, deadline: Option<Instant>) {
        let Some(batch) = self.prepare_chunk_batch(world) else {
            return;
        };
        match self.client.as_ref() {
            ClientPlatform::Java(client) => {
                let mut batch = batch;
                let chunk_packets = world.encoded_chunk_cache.packets();
                let (cancelled, encoded) = match world.server.upgrade() {
                    Some(server) if server.plugin_manager.has_handlers::<ChunkSend>() => {
                        chunk_packets.limit_batch(&mut batch, deadline);
                        let cancelled =
                            ChunkSend::retain_blocking(&server, world, &mut batch.chunks);
                        (cancelled, chunk_packets.encode(&batch))
                    }
                    _ => (Vec::new(), chunk_packets.encode_ready(&mut batch, deadline)),
                };
                let commit = self.chunk_sender.try_lock().map_or_else(
                    |_| crate::net::JavaCommit::default(),
                    |mut sender| {
                        let current_epoch = self.chunk_send_epoch.load(Ordering::Relaxed);
                        sender.cancel_pending(&batch, current_epoch, &cancelled);
                        sender.commit_batch(&batch, &encoded, &self.client, current_epoch)
                    },
                );
                self.pair_entities_in_chunks(world, &commit.sent);
                if !commit.awaiting.is_empty() || commit.batch_end.is_some() {
                    // The writer can cancel a batch end after the player leaves this world.
                    let world = world.clone();
                    let player = client.player.load_full();
                    self.spawn_task(async move {
                        if let Some(player) = player.as_ref() {
                            player.settle_java_batch(&world, commit).await;
                        }
                    });
                }
            }
            ClientPlatform::Bedrock(bedrock) => {
                let chunks = self.chunk_sender.try_lock().map_or_else(
                    |_| Vec::new(),
                    |mut sender| {
                        sender.commit_bedrock_batch(
                            &batch,
                            self.chunk_send_epoch.load(Ordering::Relaxed),
                        )
                    },
                );
                if !chunks.is_empty() {
                    let bedrock = bedrock.clone();
                    let world = world.clone();
                    let player_id = self.entity_id();
                    self.spawn_task(async move {
                        let (deliveries, chunks): (Vec<_>, Vec<_>) = chunks
                            .into_iter()
                            .map(|c| ((c.position, c.delivery_token), c.chunk))
                            .unzip();
                        let outcome = bedrock
                            .send_chunk_dispatches(&chunks, Some(batch.epoch_snapshot), &deliveries)
                            .await;
                        let (deliveries, dropped): (Vec<_>, Vec<_>) = deliveries
                            .into_iter()
                            .partition(|(pos, _)| outcome.sent.contains(pos));
                        let dropped: Vec<_> = dropped
                            .into_iter()
                            .map(|(pos, token)| (pos, token, outcome.failure(pos)))
                            .collect();
                        if let Some(player) = world.get_player_by_id(player_id) {
                            let ready = player.settle_chunk_delivery(&deliveries, &dropped);
                            Self::pair_delivered_chunks(&world, player, ready).await;
                        }
                    });
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    pub(super) fn pair_entities_in_chunks(&self, world: &Arc<World>, chunks: &[Vector2<i32>]) {
        if chunks.is_empty() {
            return;
        }
        if let Some(player) = world.get_player_by_uuid(self.gameprofile.id)
            && std::ptr::eq(player.as_ref(), self)
        {
            let pending = world.entity_tracker.pair_chunk_entities(
                &player,
                world,
                chunks,
                pumpkin_scheduler::RegionContext::current().as_ref(),
            );
            if !pending.is_empty() {
                let world = world.clone();
                self.spawn_task(async move {
                    Self::pair_delivered_chunks(&world, player, pending).await;
                });
            }
        }
    }

    pub(super) fn settle_chunk_delivery(
        &self,
        deliveries: &[(Vector2<i32>, u64)],
        dropped: &[(Vector2<i32>, u64, DeliveryFailure)],
    ) -> Vec<Vector2<i32>> {
        let mut sender = self
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ready = sender.fail_delivery(dropped);
        ready.extend(sender.mark_delivered(deliveries));
        ready
    }

    pub(crate) async fn settle_java_batch_end(&self, end: crate::net::chunk_sender::JavaBatchEnd) {
        if let Some(state) = end.wait_for_unsent().await {
            self.chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .release_unsent_batch(&state);
        }
    }

    // Pair chunks in order without delaying delivery receipts or the end of the batch.
    pub(super) async fn settle_java_batch(
        &self,
        world: &Arc<World>,
        commit: crate::net::JavaCommit,
    ) {
        // The batch bounds the channel to at most one message per chunk.
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
        let receipts = async move {
            let mut deliveries = Vec::new();
            let mut dropped = Vec::new();
            let mut pending = commit.awaiting.into_iter().peekable();
            while let Some(awaiting) = pending.next() {
                let key = (awaiting.position, awaiting.delivery_token);
                match awaiting.written.await {
                    Ok(true) => deliveries.push(key),
                    Ok(false) => {
                        dropped.push((key.0, key.1, DeliveryFailure::Cancelled));
                    }
                    Err(_) => {
                        dropped.push((key.0, key.1, DeliveryFailure::Deferred));
                    }
                }
                if pending.peek().is_none_or(|next| next.written.is_empty()) {
                    if let Some(player) = world.get_player_by_id(self.entity_id()) {
                        let ready = player.settle_chunk_delivery(&deliveries, &dropped);
                        if !ready.is_empty() {
                            let _ = send.send((player, ready));
                        }
                    }
                    deliveries.clear();
                    dropped.clear();
                }
            }
            if let Some(end) = commit.batch_end {
                self.settle_java_batch_end(end).await;
            }
        };
        let pairing = async {
            while let Some((player, ready)) = receive.recv().await {
                Self::pair_delivered_chunks(world, player, ready).await;
            }
        };
        tokio::join!(receipts, pairing);
    }

    pub(crate) async fn pair_delivered_chunks(
        world: &Arc<World>,
        player: Arc<Self>,
        ready: Vec<Vector2<i32>>,
    ) {
        if ready.is_empty() {
            return;
        }
        let player_id = player.entity_id();
        let result = world
            .run_player_chunk_job(
                player,
                PlayerChunks::Delivery(ready.clone()),
                move |world, player, pairings| {
                    let mut ready = ready;
                    if let Some(context) = pumpkin_scheduler::RegionContext::current() {
                        ready.retain(|pos| {
                            world.level.is_chunk_loaded(pos)
                                && world
                                    .regions()
                                    .region_at(*pos)
                                    .is_some_and(|route| context.contains_route(route))
                        });
                    }
                    if world
                        .get_player_by_uuid(player.gameprofile.id)
                        .is_some_and(|current| Arc::ptr_eq(&current, &player))
                    {
                        pairings.apply(&player, &world, |chunk| ready.contains(chunk));
                    }
                    if matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)) {
                        player.try_bedrock_spawn();
                    }
                },
            )
            .await;
        if let Err(error) = result
            && !error.is_owner_unavailable()
        {
            warn!("Failed to pair entities for player {player_id}: {error}");
        }
    }
}
