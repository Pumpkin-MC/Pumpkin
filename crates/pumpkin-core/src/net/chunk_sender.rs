use bytes::Bytes;
use dashmap::DashMap;
use rayon::prelude::*;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use std::collections::VecDeque;
use std::num::NonZero;
use std::sync::{Arc, Weak};
use tracing::warn;

use crate::net::java::chunk_data::CChunkData;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CChunkBatchEnd, CChunkBatchStart, CUnloadChunk};
use pumpkin_protocol::ser::NetworkWriteExt;
use pumpkin_protocol::{ClientPacket, MultiVersionJavaPacket};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::biome::cached_chunk_resolver::CachedChunkBiomeResolver;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use pumpkin_world::level::{Level, SyncChunk};

use crate::net::ClientPlatform;
use crate::world::World;

const MIN_CHUNKS_PER_TICK: f32 = 0.01;
const MAX_CHUNKS_PER_TICK: f32 = 64.0;
const INITIAL_CHUNKS_PER_TICK: f32 = 9.0;
const MAX_CONCURRENT_BATCHES: u16 = 10;
/// Encode attempts per chunk before a Bedrock dispatch is given up on.
const MAX_ENCODE_ATTEMPTS: u8 = 3;
/// Ticks a chunk cancelled by `ChunkSend` waits before it is offered again.
const CANCELLED_RETRY_TICKS: u64 = 20;

pub struct PreparedChunk {
    pub position: Vector2<i32>,
    pub chunk: SyncChunk,
}

/// A committed Bedrock chunk plus the token identifying this dispatch of it.
pub struct DispatchedChunk {
    pub position: Vector2<i32>,
    pub chunk: SyncChunk,
    pub delivery_token: u64,
}

/// Why a committed Bedrock chunk did not reach the client.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeliveryFailure {
    /// Cancelled `ChunkSend` -> parked, offered again after `CANCELLED_RETRY_TICKS`.
    Cancelled,
    /// Not queued for a passing reason (player not set, closed connection) -> retried.
    Deferred,
    /// Failed to encode -> retried up to `MAX_ENCODE_ATTEMPTS` times.
    Unencodable,
}

/// Result of a client's `send_chunks`, the same for Java and Bedrock.
#[derive(Default)]
pub struct ChunkSendOutcome {
    pub sent: Vec<Vector2<i32>>,
    /// Counted as sent, but a `PacketSentEvent` handler dropped the chunk packet with no replacement.
    pub withheld: Vec<Vector2<i32>>,
    pub failed: Vec<(Vector2<i32>, DeliveryFailure)>,
}

impl ChunkSendOutcome {
    /// A chunk with no reported outcome was never attempted -> deferred.
    #[must_use]
    pub fn failure(&self, pos: Vector2<i32>) -> DeliveryFailure {
        self.failed
            .iter()
            .find(|(failed, _)| *failed == pos)
            .map_or(DeliveryFailure::Deferred, |&(_, failure)| failure)
    }

    /// Marks every chunk a `ChunkSend` handler filtered out of `chunks` as cancelled.
    pub fn record_cancelled(&mut self, chunks: &[SyncChunk], valid: &[SyncChunk]) {
        self.failed.extend(
            chunks
                .iter()
                .filter(|chunk| !valid.iter().any(|kept| Arc::ptr_eq(kept, chunk)))
                .map(|chunk| (Vector2::new(chunk.x, chunk.z), DeliveryFailure::Cancelled)),
        );
    }
}

pub struct PreparedBatch {
    pub chunks: Vec<PreparedChunk>,
    pub loaded_chunks: Arc<DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>>,
    pub biome_zoom_seed: i64,
    pub epoch_snapshot: u32,
    /// Client protocol, only for batch flow -> chunks are always encoded as `CURRENT_MC_VERSION`.
    pub target_version: JavaMinecraftVersion,
}

#[derive(Clone)]
pub struct EncodedChunk {
    pub position: Vector2<i32>,
    pub payload: Bytes,
    pub chunk_ref: Weak<ChunkData>,
}

impl EncodedChunk {
    #[must_use]
    pub fn is_fresh_for(&self, candidate: &PreparedChunk) -> bool {
        let Some(held) = self.chunk_ref.upgrade() else {
            return false;
        };

        self.position == candidate.position && Arc::ptr_eq(&held, &candidate.chunk)
    }
}

/// A Bedrock batch committed by `commit_bedrock_batch`, as `send_chunks` checks and records it.
pub struct BedrockDispatch<'a> {
    pub epoch: u32,
    /// Delivery token of each position in the batch.
    pub tokens: &'a [(Vector2<i32>, u64)],
    /// Runs under the sender lock once the packets are queued.
    pub commit: &'a mut (dyn FnMut(&mut ChunkSender, &ChunkSendOutcome) + Send),
}

impl BedrockDispatch<'_> {
    /// Whether this dispatch of `pos` still waits to be queued, i.e. was not unloaded meanwhile.
    #[must_use]
    pub fn is_pending(&self, sender: &ChunkSender, pos: Vector2<i32>) -> bool {
        let Some(awaiting) = sender.awaiting_delivery.get(&pos) else {
            return false;
        };
        self.tokens.iter().any(|&(p, token)| {
            p == pos && (awaiting.token == token || awaiting.earlier.contains(&token))
        })
    }
}

/// Chunks the client started or stopped holding, for `PlayerChunkLoadEvent`/`PlayerChunkUnloadEvent`.
pub struct ChunkNotice {
    pub world: Arc<World>,
    pub loaded: bool,
    pub chunks: Vec<Vector2<i32>>,
}

impl std::fmt::Debug for ChunkNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkNotice")
            .field("loaded", &self.loaded)
            .field("chunks", &self.chunks)
            .finish_non_exhaustive()
    }
}

/// A committed Bedrock dispatch whose packet is still being encoded.
#[derive(Debug)]
struct AwaitingDelivery {
    token: u64,
    /// The client already held a copy before this dispatch.
    held_before: bool,
    /// Superseded dispatches of the position that may still queue the chunk.
    earlier: Vec<u64>,
}

#[derive(Debug)]
pub struct ChunkSender {
    pub pending_chunks: FxHashSet<Vector2<i32>>,
    sent_chunks: FxHashSet<Vector2<i32>>,
    /// Committed Bedrock chunks whose packets are still being encoded.
    awaiting_delivery: FxHashMap<Vector2<i32>, AwaitingDelivery>,
    /// Sent chunks whose packet a plugin dropped, so the client does not hold them.
    withheld: FxHashSet<Vector2<i32>>,
    /// Load and unload notices in the order the sender recorded them, fired by the player tick.
    notices: Vec<ChunkNotice>,
    /// Failed Bedrock encode attempts per chunk.
    encode_failures: FxHashMap<Vector2<i32>, u8>,
    /// Chunks cancelled by `ChunkSend`, by the tick they become pending again.
    /// Kept out of `pending_chunks` so they take no batch slots meanwhile.
    parked_chunks: FxHashMap<Vector2<i32>, u64>,
    /// `parked_chunks` entries in release order; stale ones are skipped.
    park_queue: VecDeque<(u64, Vector2<i32>)>,
    /// Counts `prepare_batch` calls.
    batch_tick: u64,
    /// Monotonic across resets, so a superseded dispatch can never match again.
    next_delivery_token: u64,
    pub in_flight_batches: u16,
    pub desired_rate: f32,
    pub send_quota: f32,
    pub max_in_flight: u16,
}

impl ChunkSender {
    #[must_use]
    pub fn new() -> Self {
        Self {
            pending_chunks: FxHashSet::default(),
            sent_chunks: FxHashSet::default(),
            awaiting_delivery: FxHashMap::default(),
            withheld: FxHashSet::default(),
            notices: Vec::new(),
            encode_failures: FxHashMap::default(),
            parked_chunks: FxHashMap::default(),
            park_queue: VecDeque::new(),
            batch_tick: 0,
            next_delivery_token: 0,
            in_flight_batches: 0,
            desired_rate: INITIAL_CHUNKS_PER_TICK,
            send_quota: 0.0,
            max_in_flight: 1,
        }
    }

    /// Clears all state and returns the chunks the client held.
    pub fn reset(&mut self) -> Vec<Vector2<i32>> {
        self.pending_chunks.clear();
        let held: Vec<Vector2<i32>> = self
            .sent_chunks
            .iter()
            .copied()
            .filter(|&pos| self.client_holds(pos))
            .collect();
        self.sent_chunks.clear();
        self.awaiting_delivery.clear();
        self.withheld.clear();
        self.encode_failures.clear();
        self.parked_chunks.clear();
        self.park_queue.clear();
        self.in_flight_batches = 0;
        self.send_quota = 0.0;
        held
    }

    /// A Bedrock chunk still encoding only counts once an earlier copy reached the client.
    fn client_holds(&self, pos: Vector2<i32>) -> bool {
        self.sent_chunks.contains(&pos)
            && !self.withheld.contains(&pos)
            && self
                .awaiting_delivery
                .get(&pos)
                .is_none_or(|awaiting| awaiting.held_before)
    }

    #[must_use]
    pub fn is_chunk_sent(&self, pos: &Vector2<i32>) -> bool {
        self.sent_chunks.contains(pos)
    }

    /// Vanilla `ChunkMap.isChunkTracked` -> the client holds this chunk (view checked by caller).
    #[must_use]
    pub fn is_chunk_ready(&self, pos: &Vector2<i32>) -> bool {
        self.sent_chunks.contains(pos) && !self.awaiting_delivery.contains_key(pos)
    }

    /// Queues a load or unload notice if a plugin listens for it.
    pub fn queue_notice(&mut self, world: &Arc<World>, loaded: bool, chunks: Vec<Vector2<i32>>) {
        use crate::plugin::player::player_chunk::{PlayerChunkLoadEvent, PlayerChunkUnloadEvent};
        if chunks.is_empty() {
            return;
        }
        let listening = world.server.upgrade().is_some_and(|server| {
            if loaded {
                server.plugin_manager.has_handlers::<PlayerChunkLoadEvent>()
            } else {
                server
                    .plugin_manager
                    .has_handlers::<PlayerChunkUnloadEvent>()
            }
        });
        if listening {
            self.notices.push(ChunkNotice {
                world: world.clone(),
                loaded,
                chunks,
            });
        }
    }

    #[must_use]
    pub const fn has_notices(&self) -> bool {
        !self.notices.is_empty()
    }

    pub fn take_notices(&mut self) -> Vec<ChunkNotice> {
        std::mem::take(&mut self.notices)
    }

    /// Records how a Bedrock dispatch went, under the lock its packets were queued with so a
    /// concurrent unload sees the result. Returns the positions that became ready and the
    /// positions whose chunk packet reached the client queue.
    pub fn commit_delivery(
        &mut self,
        deliveries: &[(Vector2<i32>, u64)],
        outcome: &ChunkSendOutcome,
    ) -> (Vec<Vector2<i32>>, Vec<Vector2<i32>>) {
        let (sent, dropped): (Vec<_>, Vec<_>) = deliveries
            .iter()
            .partition(|(pos, _)| outcome.sent.contains(pos));
        let dropped: Vec<_> = dropped
            .into_iter()
            .map(|(pos, token)| (pos, token, outcome.failure(pos)))
            .collect();
        // A dropped resend leaves the client its earlier copy
        let kept_copy: Vec<Vector2<i32>> = outcome
            .withheld
            .iter()
            .copied()
            .filter(|pos| {
                self.awaiting_delivery
                    .get(pos)
                    .is_some_and(|awaiting| awaiting.held_before)
            })
            .collect();
        let mut ready = self.fail_delivery(&dropped);
        let mut queued = Vec::new();
        ready.extend(self.mark_delivered(&sent, &mut queued));
        queued.retain(|pos| {
            if outcome.withheld.contains(pos) {
                if !kept_copy.contains(pos) {
                    self.withheld.insert(*pos);
                }
                false
            } else {
                self.withheld.remove(pos);
                true
            }
        });
        (ready, queued)
    }

    /// Bedrock chunks become ready once `send_chunks` has queued them. Returns the
    /// positions that became ready: a position re-enqueued since its dispatch holds a
    /// newer token and stays not ready until that dispatch completes. Every position this
    /// dispatch queued, superseded dispatches included, is pushed to `queued`.
    pub fn mark_delivered(
        &mut self,
        deliveries: &[(Vector2<i32>, u64)],
        queued: &mut Vec<Vector2<i32>>,
    ) -> Vec<Vector2<i32>> {
        let mut delivered = Vec::with_capacity(deliveries.len());
        for &(pos, token) in deliveries {
            let Some(awaiting) = self.awaiting_delivery.get_mut(&pos) else {
                continue;
            };
            if awaiting.token == token {
                queued.push(pos);
                self.awaiting_delivery.remove(&pos);
                self.encode_failures.remove(&pos);
                delivered.push(pos);
            } else if let Some(i) = awaiting.earlier.iter().position(|&t| t == token) {
                // A superseded dispatch queued the chunk, so the client holds a copy now
                awaiting.earlier.swap_remove(i);
                queued.push(pos);
                awaiting.held_before = true;
            }
        }
        delivered
    }

    /// Cancelled `ChunkSend` before dispatch -> the client never gets it, so it is parked.
    pub fn cancel_pending(
        &mut self,
        batch: &PreparedBatch,
        current_epoch: u32,
        cancelled: &[Vector2<i32>],
    ) {
        if current_epoch != batch.epoch_snapshot {
            return;
        }
        for &pos in cancelled {
            if self.pending_chunks.remove(&pos) {
                self.park(pos);
            }
        }
    }

    /// Holds a cancelled chunk back from batches until its retry tick.
    fn park(&mut self, pos: Vector2<i32>) {
        self.pending_chunks.remove(&pos);
        let release_tick = self.batch_tick + CANCELLED_RETRY_TICKS;
        self.parked_chunks.insert(pos, release_tick);
        self.park_queue.push_back((release_tick, pos));
    }

    /// Moves parked chunks whose retry tick has come back to pending.
    fn release_parked(&mut self) {
        while let Some(&(release_tick, pos)) = self.park_queue.front() {
            if release_tick > self.batch_tick {
                break;
            }
            self.park_queue.pop_front();
            if self.parked_chunks.get(&pos) == Some(&release_tick) {
                self.parked_chunks.remove(&pos);
                self.pending_chunks.insert(pos);
            }
        }
    }

    /// Bedrock dispatch that never reached the client -> no longer held, unless an earlier
    /// copy was, and pending again if retryable. A re-enqueue since then holds a newer token
    /// and is kept. Returns the positions that are ready again because the held copy is
    /// no longer awaiting a dispatch.
    pub fn fail_delivery(
        &mut self,
        failed: &[(Vector2<i32>, u64, DeliveryFailure)],
    ) -> Vec<Vector2<i32>> {
        let mut ready = Vec::new();
        for &(pos, token, failure) in failed {
            let Some(awaiting) = self.awaiting_delivery.get_mut(&pos) else {
                continue;
            };
            if awaiting.token != token {
                // A superseded dispatch failed; the newer one decides the outcome
                if let Some(i) = awaiting.earlier.iter().position(|&t| t == token) {
                    awaiting.earlier.swap_remove(i);
                }
                continue;
            }
            if let Some(earlier) = awaiting.earlier.pop() {
                // An earlier dispatch could still queue the chunk, so it stays sent
                awaiting.token = earlier;
            } else {
                let held_before = awaiting.held_before;
                self.awaiting_delivery.remove(&pos);
                if held_before {
                    ready.push(pos);
                } else {
                    self.sent_chunks.remove(&pos);
                }
            }

            let retry = match failure {
                DeliveryFailure::Cancelled => {
                    self.park(pos);
                    continue;
                }
                DeliveryFailure::Deferred => true,
                DeliveryFailure::Unencodable => self.record_encode_failure(pos),
            };
            if retry {
                self.pending_chunks.insert(pos);
            }
        }
        ready
    }

    /// Counts a failed encode. `false` once the chunk is given up on.
    fn record_encode_failure(&mut self, pos: Vector2<i32>) -> bool {
        let attempts = self.encode_failures.entry(pos).or_default();
        *attempts += 1;
        if *attempts < MAX_ENCODE_ATTEMPTS {
            return true;
        }
        self.encode_failures.remove(&pos);
        warn!("Giving up on chunk {pos:?} after {MAX_ENCODE_ATTEMPTS} encode attempts");
        false
    }

    #[must_use]
    pub fn sent_chunks_count(&self) -> usize {
        self.sent_chunks.len()
    }

    /// Chunks the client holds, without Bedrock dispatches still being queued.
    #[must_use]
    pub fn ready_chunks_count(&self) -> usize {
        self.sent_chunks
            .len()
            .saturating_sub(self.awaiting_delivery.len())
    }

    /// Records a chunk sent outside the batch path as held.
    pub fn mark_sent_out_of_band(&mut self, pos: Vector2<i32>) {
        self.pending_chunks.remove(&pos);
        self.parked_chunks.remove(&pos);
        self.awaiting_delivery.remove(&pos);
        self.encode_failures.remove(&pos);
        self.withheld.remove(&pos);
        self.sent_chunks.insert(pos);
    }

    pub const fn on_batch_acknowledged(&mut self, client_requested_rate: f32) -> bool {
        if self.in_flight_batches == 0 {
            return false;
        }

        self.in_flight_batches = self.in_flight_batches.saturating_sub(1);
        self.desired_rate = if client_requested_rate.is_nan() {
            MIN_CHUNKS_PER_TICK
        } else {
            client_requested_rate.clamp(MIN_CHUNKS_PER_TICK, MAX_CHUNKS_PER_TICK)
        };

        if self.in_flight_batches == 0 {
            self.send_quota = 1.0;
        }

        self.max_in_flight = MAX_CONCURRENT_BATCHES;
        true
    }

    /// Vanilla `ChunkMap.markChunkPendingToSend` -> a held copy stays tracked while re-queued.
    pub fn enqueue_chunk(&mut self, pos: Vector2<i32>) {
        // A Bedrock dispatch still encoding keeps its marker until it resolves
        self.parked_chunks.remove(&pos);
        self.pending_chunks.insert(pos);
    }

    /// Returns whether the client held the chunk and, on Java, was told to drop it.
    pub fn unload_chunk(&mut self, client: &ClientPlatform, pos: Vector2<i32>) -> bool {
        let held = self.client_holds(pos);
        self.pending_chunks.remove(&pos);
        self.awaiting_delivery.remove(&pos);
        self.encode_failures.remove(&pos);
        self.parked_chunks.remove(&pos);
        self.withheld.remove(&pos);
        let was_sent = self.sent_chunks.remove(&pos);
        if was_sent
            && let ClientPlatform::Java(java_client) = client
            && !java_client.is_closed()
            && !java_client.try_send_packet(&CUnloadChunk::new(pos.x, pos.y))
        {
            // A cancelled unload packet leaves the chunk on the client until a reset
            self.sent_chunks.insert(pos);
            return false;
        }
        held
    }

    fn collect_sorted_candidates(
        &self,
        level: &Level,
        center: Vector2<i32>,
        view_distance: NonZero<u8>,
    ) -> Vec<PreparedChunk> {
        let quota_limit = self.send_quota.floor() as usize;
        let mut ready = Vec::with_capacity(quota_limit);

        // If pending_chunks is small, sorting it directly avoids scanning offsets.
        if self.pending_chunks.len() <= 16 {
            let mut sorted: Vec<Vector2<i32>> = self.pending_chunks.iter().copied().collect();
            sorted.sort_unstable_by_key(|pos| {
                let dx = (pos.x - center.x).unsigned_abs() as u64;
                let dz = (pos.y - center.y).unsigned_abs() as u64;
                dx * dx + dz * dz
            });

            for pos in sorted {
                if ready.len() >= quota_limit {
                    break;
                }

                if let Some(chunk) = level.loaded_chunks.get(&pos) {
                    ready.push(PreparedChunk {
                        position: pos,
                        chunk: chunk.value().clone(),
                    });
                }
            }
        } else {
            // Re-use precompiled cylindrical chunk view LUT which is already sorted center-outward.
            let offsets = Cylindrical::get_offsets(view_distance.get());
            for &(dx, dy) in offsets {
                if ready.len() >= quota_limit {
                    break;
                }

                let pos = Vector2::new(center.x + i32::from(dx), center.y + i32::from(dy));
                if self.pending_chunks.contains(&pos)
                    && let Some(chunk) = level.loaded_chunks.get(&pos)
                {
                    ready.push(PreparedChunk {
                        position: pos,
                        chunk: chunk.value().clone(),
                    });
                }
            }

            // Fallback for any pending chunks outside the precomputed table
            if ready.is_empty() {
                for &pos in &self.pending_chunks {
                    if ready.len() >= quota_limit {
                        break;
                    }
                    if let Some(chunk) = level.loaded_chunks.get(&pos) {
                        ready.push(PreparedChunk {
                            position: pos,
                            chunk: chunk.value().clone(),
                        });
                    }
                }
            }
        }

        ready
    }

    pub fn prepare_batch(
        &mut self,
        level: &Level,
        player_chunk: Vector2<i32>,
        view_distance: NonZero<u8>,
        epoch: u32,
        version: JavaMinecraftVersion,
    ) -> Option<PreparedBatch> {
        self.batch_tick += 1;
        self.release_parked();

        if version >= JavaMinecraftVersion::V_1_20_2 && self.in_flight_batches >= self.max_in_flight
        {
            return None;
        }

        let max_batch = self.desired_rate.max(1.0);
        self.send_quota = (self.send_quota + self.desired_rate).min(max_batch);

        if self.send_quota < 1.0 || self.pending_chunks.is_empty() {
            return None;
        }

        let candidates = self.collect_sorted_candidates(level, player_chunk, view_distance);
        if candidates.is_empty() {
            return None;
        }

        Some(PreparedBatch {
            chunks: candidates,
            loaded_chunks: level.loaded_chunks.clone(),
            biome_zoom_seed: level.biome_zoom_seed(),
            epoch_snapshot: epoch,
            target_version: version,
        })
    }

    pub fn encode_batch(
        batch: &PreparedBatch,
        cache: &mut FxHashMap<Vector2<i32>, EncodedChunk>,
    ) -> Vec<EncodedChunk> {
        let cached_map = &*cache;

        let encoded_results: Vec<Option<EncodedChunk>> = batch
            .chunks
            .par_iter()
            .map(|candidate| {
                let pos = candidate.position;
                if let Some(cached) = cached_map.get(&pos)
                    && cached.is_fresh_for(candidate)
                {
                    return Some(cached.clone());
                }

                let chunk = &candidate.chunk;
                let mut chunk_buf = Vec::with_capacity(32 * 1024);
                if chunk_buf
                    .write_var_int(&VarInt(CChunkData::to_id(CURRENT_MC_VERSION)))
                    .is_err()
                {
                    return None;
                }
                let biomes = CachedChunkBiomeResolver::new(
                    chunk,
                    &batch.loaded_chunks,
                    batch.biome_zoom_seed,
                )
                .fill_sections();
                if CChunkData::new(chunk, &biomes)
                    .write_packet_data(&mut chunk_buf, &CURRENT_MC_VERSION)
                    .is_err()
                {
                    return None;
                }

                Some(EncodedChunk {
                    position: pos,
                    payload: Bytes::from(chunk_buf),
                    chunk_ref: Arc::downgrade(chunk),
                })
            })
            .collect();

        let mut output = Vec::with_capacity(encoded_results.len());
        for encoded in encoded_results.into_iter().flatten() {
            cache.insert(encoded.position, encoded.clone());
            output.push(encoded);
        }

        output
    }

    #[must_use]
    pub fn encode_batch_shared(
        batch: &PreparedBatch,
        cache: &dashmap::DashMap<Vector2<i32>, EncodedChunk>,
    ) -> Vec<EncodedChunk> {
        batch
            .chunks
            .par_iter()
            .filter_map(|candidate| {
                let pos = candidate.position;
                if let Some(cached) = cache.get(&pos)
                    && cached.is_fresh_for(candidate)
                {
                    return Some(cached.value().clone());
                }

                let chunk = &candidate.chunk;
                let mut chunk_buf = Vec::with_capacity(32 * 1024);
                if chunk_buf
                    .write_var_int(&VarInt(CChunkData::to_id(CURRENT_MC_VERSION)))
                    .is_err()
                {
                    return None;
                }
                let biomes = CachedChunkBiomeResolver::new(
                    chunk,
                    &batch.loaded_chunks,
                    batch.biome_zoom_seed,
                )
                .fill_sections();
                if CChunkData::new(chunk, &biomes)
                    .write_packet_data(&mut chunk_buf, &CURRENT_MC_VERSION)
                    .is_err()
                {
                    return None;
                }

                let encoded = EncodedChunk {
                    position: pos,
                    payload: Bytes::from(chunk_buf),
                    chunk_ref: Arc::downgrade(chunk),
                };
                cache.insert(pos, encoded.clone());
                Some(encoded)
            })
            .collect()
    }

    /// Chunks `encode_batch` dropped stay pending, retried a bounded number of times.
    fn settle_unencoded(&mut self, batch: &PreparedBatch, encoded_chunks: &[EncodedChunk]) {
        for candidate in &batch.chunks {
            let pos = candidate.position;
            if self.pending_chunks.contains(&pos)
                && !encoded_chunks.iter().any(|encoded| encoded.position == pos)
                && !self.record_encode_failure(pos)
            {
                self.pending_chunks.remove(&pos);
            }
        }
    }

    // TODO: a chunk's lifecycle is built twice: `commit_batch` (Java, marks sent once queued)
    // and `commit_bedrock_batch` (Bedrock, marks sent first and settles through
    // `mark_delivered` / `fail_delivery`). Both should share one token-based path.
    pub fn commit_batch(
        &mut self,
        batch: &PreparedBatch,
        encoded_chunks: &[EncodedChunk],
        client: &ClientPlatform,
        current_epoch: u32,
    ) -> Vec<Vector2<i32>> {
        if current_epoch != batch.epoch_snapshot {
            return Vec::new();
        }

        self.settle_unencoded(batch, encoded_chunks);
        if encoded_chunks.is_empty() {
            return Vec::new();
        }

        let mut dispatched_positions = Vec::with_capacity(encoded_chunks.len());
        let version = batch.target_version;

        let batch_client = match client {
            ClientPlatform::Java(java_client) if version >= JavaMinecraftVersion::V_1_20_2 => {
                // Without the start packet the client would get an end packet out of nowhere
                if !java_client.try_send_packet(&CChunkBatchStart) {
                    return Vec::new();
                }
                Some(java_client)
            }
            _ => None,
        };

        for chunk in encoded_chunks {
            if !self.pending_chunks.remove(&chunk.position) {
                continue;
            }

            // A dropped packet (e.g. cancelled `PacketSentEvent`) never reached the client.
            let queued = match client {
                ClientPlatform::Java(java_client) => {
                    java_client.try_enqueue_packet_data(chunk.payload.clone())
                }
                ClientPlatform::Bedrock(_) => {
                    client.try_enqueue_packet(chunk.payload.clone());
                    true
                }
                ClientPlatform::SimulatedPlayer(_) => true,
            };
            if queued {
                self.encode_failures.remove(&chunk.position);
                self.sent_chunks.insert(chunk.position);
                dispatched_positions.push(chunk.position);
            } else {
                // Dropped on purpose (e.g. a `PacketSentEvent` cancel) -> offered again later
                self.park(chunk.position);
            }
        }

        let sent_count = dispatched_positions.len();
        // A started batch is always closed. The client acks every `CChunkBatchEnd` it receives,
        // so only a queued one counts as in flight
        if let Some(java_client) = batch_client
            && java_client.try_send_packet(&CChunkBatchEnd::new(sent_count as u16))
        {
            self.in_flight_batches = self.in_flight_batches.saturating_add(1);
        }
        self.send_quota -= sent_count as f32;

        dispatched_positions
    }

    /// Marks a prepared Bedrock batch as dispatched and returns its chunks for encoding.
    ///
    /// Bedrock chunks use a different encoder from Java chunks, but they must still move from
    /// `pending_chunks` to `sent_chunks`. Otherwise the same batch is selected every tick and the
    /// Bedrock login flow never reaches its minimum-chunk spawn threshold.
    /// They stay not ready until [`Self::mark_delivered`].
    pub fn commit_bedrock_batch(
        &mut self,
        batch: &PreparedBatch,
        current_epoch: u32,
    ) -> Vec<DispatchedChunk> {
        if current_epoch != batch.epoch_snapshot || batch.chunks.is_empty() {
            return Vec::new();
        }

        let mut dispatched_chunks = Vec::with_capacity(batch.chunks.len());
        for candidate in &batch.chunks {
            if !self.pending_chunks.remove(&candidate.position) {
                continue;
            }

            let delivery_token = self.next_delivery_token;
            self.next_delivery_token += 1;
            let (held_before, earlier) = match self.awaiting_delivery.remove(&candidate.position) {
                Some(mut previous) => {
                    previous.earlier.push(previous.token);
                    (previous.held_before, previous.earlier)
                }
                None => (self.client_holds(candidate.position), Vec::new()),
            };
            self.sent_chunks.insert(candidate.position);
            self.awaiting_delivery.insert(
                candidate.position,
                AwaitingDelivery {
                    token: delivery_token,
                    held_before,
                    earlier,
                },
            );
            dispatched_chunks.push(DispatchedChunk {
                position: candidate.position,
                chunk: candidate.chunk.clone(),
                delivery_token,
            });
        }

        self.send_quota -= dispatched_chunks.len() as f32;
        dispatched_chunks
    }
}

impl Default for ChunkSender {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_batch_moves_pending_chunks_to_sent() {
        let position = Vector2::new(3, -2);
        let chunk = ChunkData::empty_sync(position.x, position.y);
        let batch = PreparedBatch {
            chunks: vec![PreparedChunk {
                position,
                chunk: chunk.clone(),
            }],
            epoch_snapshot: 7,
            target_version: JavaMinecraftVersion::V_1_20_2,
            loaded_chunks: Arc::default(),
            biome_zoom_seed: 0,
        };
        let mut sender = ChunkSender::new();
        sender.enqueue_chunk(position);
        sender.send_quota = 1.0;

        let dispatched = sender.commit_bedrock_batch(&batch, 7);

        assert_eq!(dispatched.len(), 1);
        assert!(Arc::ptr_eq(&dispatched[0].chunk, &chunk));
        assert!(!sender.pending_chunks.contains(&position));
        assert!(sender.is_chunk_sent(&position));
        assert_eq!(sender.sent_chunks_count(), 1);
        assert_eq!(sender.send_quota, 0.0);

        let repeated = sender.commit_bedrock_batch(&batch, 7);

        assert!(repeated.is_empty());
        assert_eq!(sender.sent_chunks_count(), 1);
        assert_eq!(sender.send_quota, 0.0);
    }

    #[test]
    fn bedrock_batch_ignores_a_stale_epoch() {
        let position = Vector2::new(3, -2);
        let batch = PreparedBatch {
            chunks: vec![PreparedChunk {
                position,
                chunk: ChunkData::empty_sync(position.x, position.y),
            }],
            epoch_snapshot: 7,
            target_version: JavaMinecraftVersion::V_1_20_2,
            loaded_chunks: Arc::default(),
            biome_zoom_seed: 0,
        };
        let mut sender = ChunkSender::new();
        sender.enqueue_chunk(position);

        let dispatched = sender.commit_bedrock_batch(&batch, 8);

        assert!(dispatched.is_empty());
        assert!(sender.pending_chunks.contains(&position));
        assert_eq!(sender.sent_chunks_count(), 0);
    }

    #[test]
    fn watchers_become_ready_on_their_own_delivery() {
        let position = Vector2::new(1, 4);
        let batch = PreparedBatch {
            chunks: vec![PreparedChunk {
                position,
                chunk: ChunkData::empty_sync(position.x, position.y),
            }],
            epoch_snapshot: 0,
            target_version: JavaMinecraftVersion::V_1_20_2,
            loaded_chunks: Arc::default(),
            biome_zoom_seed: 0,
        };
        let mut first = ChunkSender::new();
        let mut second = ChunkSender::new();
        first.enqueue_chunk(position);
        second.enqueue_chunk(position);
        assert!(!first.is_chunk_ready(&position));
        assert!(!second.is_chunk_ready(&position));

        let first_dispatch = first.commit_bedrock_batch(&batch, 0);
        assert!(!first.is_chunk_ready(&position));
        first.mark_delivered(
            &[(position, first_dispatch[0].delivery_token)],
            &mut Vec::new(),
        );
        assert!(first.is_chunk_ready(&position));
        assert!(!second.is_chunk_ready(&position));

        let second_dispatch = second.commit_bedrock_batch(&batch, 0);
        assert!(!second.is_chunk_ready(&position));
        second.mark_delivered(
            &[(position, second_dispatch[0].delivery_token)],
            &mut Vec::new(),
        );
        assert!(second.is_chunk_ready(&position));

        // Re-queueing a held chunk keeps it tracked.
        first.enqueue_chunk(position);
        assert!(first.is_chunk_ready(&position));
        assert!(second.is_chunk_ready(&position));
    }

    #[test]
    fn stale_bedrock_delivery_cannot_clear_a_newer_batchs_marker() {
        // A world change resets the sender and re-sends the same relative position
        // under a new epoch while the old dispatch is still awaiting send_chunks.
        let position = Vector2::new(5, -1);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let stale = sender.commit_bedrock_batch(&batch_for(position, 0), 0);

        sender.reset();
        sender.enqueue_chunk(position);
        sender.commit_bedrock_batch(&batch_for(position, 1), 1);
        assert!(!sender.is_chunk_ready(&position));

        let delivered =
            sender.mark_delivered(&[(position, stale[0].delivery_token)], &mut Vec::new());

        assert!(delivered.is_empty());
        assert!(!sender.is_chunk_ready(&position));
    }

    #[test]
    fn same_epoch_re_enqueue_keeps_its_own_delivery_marker() {
        // Re-enqueueing within one epoch dispatches the position again while the
        // first task is still awaiting send_chunks.
        let position = Vector2::new(-3, 8);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let first = sender.commit_bedrock_batch(&batch_for(position, 0), 0);

        sender.enqueue_chunk(position);
        let second = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        assert_ne!(first[0].delivery_token, second[0].delivery_token);
        assert!(!sender.is_chunk_ready(&position));

        // First task finishes last: its token is superseded, nothing clears.
        let delivered =
            sender.mark_delivered(&[(position, first[0].delivery_token)], &mut Vec::new());
        assert!(delivered.is_empty());
        assert!(!sender.is_chunk_ready(&position));

        let delivered =
            sender.mark_delivered(&[(position, second[0].delivery_token)], &mut Vec::new());
        assert_eq!(delivered, vec![position]);
        assert!(sender.is_chunk_ready(&position));
    }

    #[test]
    fn dropped_chunk_packet_is_not_held() {
        let position = Vector2::new(5, -1);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let dispatched = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        // A PacketSentEvent handler dropped the chunk packet without a replacement
        let outcome = ChunkSendOutcome {
            sent: vec![position],
            withheld: vec![position],
            ..ChunkSendOutcome::default()
        };
        let (_, queued) =
            sender.commit_delivery(&[(position, dispatched[0].delivery_token)], &outcome);
        assert!(queued.is_empty());
        assert!(sender.reset().is_empty());
    }

    #[test]
    fn re_enqueue_during_dispatch_is_not_counted_ready() {
        let position = Vector2::new(2, 2);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let first = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        sender.enqueue_chunk(position);

        assert_eq!(sender.ready_chunks_count(), 0);
        assert!(!sender.is_chunk_ready(&position));

        sender.mark_delivered(&[(position, first[0].delivery_token)], &mut Vec::new());
        assert_eq!(sender.ready_chunks_count(), 1);
    }

    #[test]
    fn deferred_first_delivery_is_pending_again() {
        let position = Vector2::new(4, 0);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let dispatch = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        sender.fail_delivery(&[(
            position,
            dispatch[0].delivery_token,
            DeliveryFailure::Deferred,
        )]);

        assert!(sender.pending_chunks.contains(&position));
        assert!(!sender.is_chunk_sent(&position));
    }

    #[test]
    fn cancelled_delivery_is_parked_then_retried() {
        let position = Vector2::new(-1, 6);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let dispatch = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        sender.fail_delivery(&[(
            position,
            dispatch[0].delivery_token,
            DeliveryFailure::Cancelled,
        )]);

        assert!(!sender.pending_chunks.contains(&position));
        assert!(!sender.is_chunk_sent(&position));

        for _ in 1..CANCELLED_RETRY_TICKS {
            sender.batch_tick += 1;
            sender.release_parked();
            assert!(!sender.pending_chunks.contains(&position));
        }
        sender.batch_tick += 1;
        sender.release_parked();
        assert!(sender.pending_chunks.contains(&position));
    }

    #[test]
    fn cancelled_java_chunk_is_parked() {
        let position = Vector2::new(9, -9);
        let batch = batch_for(position, 3);
        let mut sender = ChunkSender::new();
        sender.enqueue_chunk(position);

        sender.cancel_pending(&batch, 3, &[position]);

        assert!(!sender.pending_chunks.contains(&position));
        assert!(sender.parked_chunks.contains_key(&position));
    }

    #[test]
    fn java_chunk_that_never_encodes_is_dropped_after_bounded_attempts() {
        let position = Vector2::new(4, 4);
        let batch = batch_for(position, 0);
        let mut sender = ChunkSender::new();
        sender.enqueue_chunk(position);

        for attempt in 1..=MAX_ENCODE_ATTEMPTS {
            assert!(sender.pending_chunks.contains(&position));
            sender.settle_unencoded(&batch, &[]);
            assert_eq!(
                sender.pending_chunks.contains(&position),
                attempt < MAX_ENCODE_ATTEMPTS
            );
        }
    }

    #[test]
    fn re_enqueue_or_reset_drops_a_parked_chunk() {
        let position = Vector2::new(2, -7);
        let mut sender = ChunkSender::new();
        sender.enqueue_chunk(position);
        sender.cancel_pending(&batch_for(position, 0), 0, &[position]);

        // A republish sends now instead of waiting.
        sender.enqueue_chunk(position);
        assert!(sender.pending_chunks.contains(&position));
        assert!(!sender.parked_chunks.contains_key(&position));

        // A stale queue entry cannot release a later park early.
        sender.batch_tick += 1;
        sender.cancel_pending(&batch_for(position, 0), 0, &[position]);
        sender.batch_tick += CANCELLED_RETRY_TICKS - 1;
        sender.release_parked();
        assert!(!sender.pending_chunks.contains(&position));

        sender.reset();
        assert!(sender.parked_chunks.is_empty());
    }

    #[test]
    fn unencodable_delivery_gives_up_after_bounded_attempts() {
        let position = Vector2::new(7, 7);
        let mut sender = ChunkSender::new();
        sender.enqueue_chunk(position);

        for attempt in 1..=MAX_ENCODE_ATTEMPTS {
            let dispatch = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
            assert_eq!(dispatch.len(), 1);
            sender.fail_delivery(&[(
                position,
                dispatch[0].delivery_token,
                DeliveryFailure::Unencodable,
            )]);
            assert_eq!(
                sender.pending_chunks.contains(&position),
                attempt < MAX_ENCODE_ATTEMPTS
            );
        }

        assert!(!sender.is_chunk_sent(&position));
        assert!(
            sender
                .commit_bedrock_batch(&batch_for(position, 0), 0)
                .is_empty()
        );
    }

    #[test]
    fn failed_resend_of_a_held_chunk_keeps_it_held() {
        let position = Vector2::new(0, -5);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let first = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        sender.mark_delivered(&[(position, first[0].delivery_token)], &mut Vec::new());

        sender.enqueue_chunk(position);
        let resend = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        let ready = sender.fail_delivery(&[(
            position,
            resend[0].delivery_token,
            DeliveryFailure::Cancelled,
        )]);

        // Entities that appeared while the resend was in flight need pairing now
        assert_eq!(ready, [position]);
        assert!(sender.is_chunk_ready(&position));
        assert!(sender.parked_chunks.contains_key(&position));
    }

    #[test]
    fn failed_redispatch_keeps_chunk_sent_while_an_earlier_one_is_in_flight() {
        let position = Vector2::new(1, 1);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let first = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        sender.enqueue_chunk(position);
        let second = sender.commit_bedrock_batch(&batch_for(position, 0), 0);

        sender.fail_delivery(&[(
            position,
            second[0].delivery_token,
            DeliveryFailure::Cancelled,
        )]);
        assert!(sender.is_chunk_sent(&position));

        // The earlier dispatch then queues the chunk
        let delivered =
            sender.mark_delivered(&[(position, first[0].delivery_token)], &mut Vec::new());
        assert_eq!(delivered, vec![position]);
        assert!(sender.is_chunk_ready(&position));
    }

    #[test]
    fn earlier_dispatch_delivered_before_a_failed_redispatch_keeps_chunk_held() {
        let position = Vector2::new(1, 2);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let first = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        sender.enqueue_chunk(position);
        let second = sender.commit_bedrock_batch(&batch_for(position, 0), 0);

        sender.mark_delivered(&[(position, first[0].delivery_token)], &mut Vec::new());
        sender.fail_delivery(&[(
            position,
            second[0].delivery_token,
            DeliveryFailure::Deferred,
        )]);

        assert!(sender.is_chunk_ready(&position));
        assert!(sender.pending_chunks.contains(&position));
    }

    #[test]
    fn out_of_band_send_and_re_enqueue_leave_no_parked_entry() {
        let position = Vector2::new(6, 6);
        let mut sender = ChunkSender::new();
        sender.enqueue_chunk(position);
        sender.cancel_pending(&batch_for(position, 0), 0, &[position]);

        sender.mark_sent_out_of_band(position);
        sender.batch_tick += CANCELLED_RETRY_TICKS;
        sender.release_parked();

        assert!(!sender.pending_chunks.contains(&position));
    }

    #[test]
    fn cancelled_redispatch_waits_for_its_retry_tick() {
        let position = Vector2::new(-4, -4);
        let mut sender = ChunkSender::new();

        sender.enqueue_chunk(position);
        let dispatch = sender.commit_bedrock_batch(&batch_for(position, 0), 0);
        sender.enqueue_chunk(position);
        sender.fail_delivery(&[(
            position,
            dispatch[0].delivery_token,
            DeliveryFailure::Cancelled,
        )]);

        assert!(!sender.pending_chunks.contains(&position));
        assert!(sender.parked_chunks.contains_key(&position));
    }

    fn batch_for(position: Vector2<i32>, epoch_snapshot: u32) -> PreparedBatch {
        PreparedBatch {
            chunks: vec![PreparedChunk {
                position,
                chunk: ChunkData::empty_sync(position.x, position.y),
            }],
            epoch_snapshot,
            target_version: JavaMinecraftVersion::V_1_20_2,
            loaded_chunks: Arc::default(),
            biome_zoom_seed: 0,
        }
    }
}
