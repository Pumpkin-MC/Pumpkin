//! Reserve the destination chunk so regular ticks cannot send it twice during login or respawn.

use super::{Arc, ChunkSender, PreparedBatch, PreparedChunk, SyncChunk, Vector2};
use crate::{
    entity::{EntityBase, player::Player},
    net::{DisconnectReason, java::Enqueued},
    plugin::world::chunk_send::ChunkSend,
    world::World,
};
use pumpkin_util::text::TextComponent;
use std::sync::{MutexGuard, PoisonError, atomic::Ordering};
use tokio::sync::oneshot;

pub struct CenterChunkReservation {
    player: Arc<Player>,
    claim: Arc<()>,
    epoch: u32,
    position: Vector2<i32>,
}

impl CenterChunkReservation {
    pub(crate) fn reserve(player: &Arc<Player>) -> Self {
        let mut sender = player
            .chunk_sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Self::claim(player, &mut sender)
    }

    /// Returns `None` if a send is in progress, even from a callback on that send.
    pub(crate) fn reserve_if_idle(player: &Arc<Player>) -> Option<Self> {
        let mut sender = player
            .chunk_sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (sender.center.strong_count() == 0).then(|| Self::claim(player, &mut sender))
    }

    fn claim(player: &Arc<Player>, sender: &mut ChunkSender) -> Self {
        // The sender holds a weak reference so cancellation cannot leave a stale reservation.
        let claim = Arc::new(());
        sender.offer = sender.offer.wrapping_add(1);
        sender.center = Arc::downgrade(&claim);
        Self {
            player: player.clone(),
            claim,
            epoch: player.chunk_send_epoch.load(Ordering::Relaxed),
            position: player.get_entity().chunk_pos.load(),
        }
    }

    fn claimed_sender(&self) -> Option<MutexGuard<'_, ChunkSender>> {
        let sender = self
            .player
            .chunk_sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::ptr::eq(sender.center.as_ptr(), Arc::as_ptr(&self.claim)).then_some(sender)
    }

    fn at_destination(&self) -> bool {
        self.epoch == self.player.chunk_send_epoch.load(Ordering::Relaxed)
            && self.position == self.player.get_entity().chunk_pos.load()
    }

    fn sender(&self) -> Option<MutexGuard<'_, ChunkSender>> {
        self.claimed_sender().filter(|_| self.at_destination())
    }

    fn settle(&self, world: &World, chunk: &SyncChunk, sent: bool) -> bool {
        let Some(mut sender) = self.claimed_sender() else {
            return false;
        };
        if !std::ptr::eq(self.player.world().as_ref(), world) {
            return false;
        }
        let current = self.at_destination();
        // A local teleport can leave the previous center in view. A transfer clears the claim.
        if sent
            && (current
                || self
                    .player
                    .watched_section
                    .load()
                    .is_within_distance(self.position.x, self.position.y))
        {
            sender.mark_center_sent(&world.level, self.position, chunk);
        }
        current
    }

    // ASYNC: Keep the sender lock free while waiting for terrain and the writer.
    pub(crate) async fn send(self, world: &World) -> bool {
        let player = self.player.clone();
        let Some(client) = player.client.java() else {
            return true;
        };
        let current = player.world();
        if !std::ptr::eq(current.as_ref(), world) || self.sender().is_none() {
            return false;
        }
        let level = &world.level;
        let Some(chunk) = level
            .try_get_or_fetch_chunk(self.position, Arc::clone)
            .await
        else {
            if self.sender().is_some() {
                player.kick(
                    DisconnectReason::Kicked,
                    &TextComponent::text("Could not load the destination chunk."),
                );
            }
            return false;
        };
        let Some(server) = world.server.upgrade() else {
            return false;
        };
        // A callback cannot wait on its own writer or region.
        if self.sender().is_none() {
            return false;
        }
        if pumpkin_scheduler::RegionContext::current().is_some() || client.writer_busy() {
            return true;
        }
        if server.plugin_manager.has_handlers::<ChunkSend>()
            && ChunkSend::filter(&server, &current, std::slice::from_ref(&chunk))
                .await
                .is_empty()
        {
            return self.sender().is_some();
        }
        let Some(offer) = self.sender().map(|sender| sender.offer) else {
            return false;
        };
        let chunk_packets = world.encoded_chunk_cache.packets();
        let batch = PreparedBatch {
            offer,
            chunks: vec![PreparedChunk {
                position: self.position,
                chunk: chunk.clone(),
            }],
            loaded_chunks: level.loaded_chunks.clone(),
            biome_zoom_seed: level.biome_zoom_seed(),
            has_skylight: world.dimension.has_skylight,
            epoch_snapshot: self.epoch,
            target_version: client.version.load(),
        };
        let (tx, rx) = oneshot::channel();
        server.compute_executor.spawn(move || {
            let _ = tx.send(chunk_packets.encode(&batch).pop());
        });
        let Ok(Some(packet)) = rx.await else {
            return self.sender().is_some();
        };
        let (written, batch_end) = {
            let Some(mut sender) = self.sender() else {
                return false;
            };
            if !packet.sources.current(&chunk)
                || !level
                    .loaded_chunks
                    .get(&self.position)
                    .is_some_and(|loaded| Arc::ptr_eq(loaded.value(), &chunk))
            {
                return true;
            }
            let (written, end) = client.enqueue_center(packet.payload, &packet.frame, || {
                packet.sources.same_chunk(&chunk)
            });
            (written, end.and_then(|end| sender.record_batch_end(end)))
        };
        // The client acknowledges the end even if a plugin cancelled the only chunk.
        if let Some(end) = batch_end {
            let player = player.clone();
            client.spawn_task(async move { player.settle_java_batch_end(end).await });
        }
        let Enqueued::Tracked(written) = written else {
            return self.sender().is_some();
        };
        // Keep the claim until the writer finishes, even if the respawn is cancelled.
        let Some(receipt) = client.spawn_task(async move {
            let sent = written.await == Ok(true);
            self.settle(&current, &chunk, sent)
        }) else {
            return false;
        };
        receipt.await.unwrap_or(false)
    }
}
