use bytes::Bytes;
use dashmap::{DashMap, try_result::TryResult};
use rayon::prelude::*;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use std::collections::VecDeque;
use std::num::NonZero;
use std::sync::{Arc, OnceLock, Weak};
use tracing::{error, warn};

use crate::net::java::chunk_data::CChunkData;
use crate::net::java::chunk_data::anti_xray::{
    AntiXray, ChunkEdges, EdgeResult, LoadedChunks, MissingFaces,
};
use crate::net::java::chunk_frame::ChunkFrameSlot;
use pumpkin_data::{BlockDirection, BlockStateId};
use pumpkin_protocol::java::client::play::{CBlockUpdate, CMultiBlockUpdate, CUnloadChunk};
use pumpkin_util::math::position::{BlockPos, chunk_section_from_pos};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::biome::cached_chunk_resolver::CachedChunkBiomeResolver;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::chunk::palette::BlockPalette;
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use pumpkin_world::level::{Level, SyncChunk};

use crate::net::ClientPlatform;
use crate::net::java::{Enqueued, JavaClient};
use crate::world::World;

const MIN_CHUNKS_PER_TICK: f32 = 0.01;
const MAX_CHUNKS_PER_TICK: f32 = 64.0;
/// At most 64 section faces (16,384 cells) per Java player per tick.
const MAX_EDGE_SECTIONS_PER_TICK: usize = 64;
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

/// Each world and each set of protection rules has its own packet cache.
#[derive(Default)]
pub(crate) struct ChunkPacketCache {
    slots: DashMap<Vector2<i32>, CachedChunk, FxBuildHasher>,
}

enum CachedChunk {
    // Direct sends run outside the player tick. Only overlapping requests share them.
    Direct(Weak<ChunkEncoding>),
    Batch(Arc<ChunkEncoding>),
}

type EncodedChunkPayload = ((u64, u64), Bytes, ChunkEdges);

struct ChunkEncoding {
    source: Weak<ChunkData>,
    payload: OnceLock<Option<EncodedChunkPayload>>,
    frame: ChunkFrameSlot,
}

impl CachedChunk {
    fn matching(&self, chunk: &SyncChunk) -> Option<Arc<ChunkEncoding>> {
        let slot = match self {
            Self::Batch(slot) => slot.clone(),
            // A queued worker can still hold a completed direct send. A new request
            // must not reuse that snapshot after the chunk has changed in place.
            Self::Direct(slot) => slot.upgrade().filter(|slot| slot.payload.get().is_none())?,
        };
        (slot.source.as_ptr() == Arc::as_ptr(chunk)).then_some(slot)
    }
}

impl ChunkPacketCache {
    fn for_view<'a>(&'a self, anti_xray: Option<&'a AntiXray>) -> &'a Self {
        anti_xray.map_or(self, |rules| &rules.encoded_chunks)
    }

    pub(crate) fn clear(&self) {
        self.slots.clear();
    }

    pub(crate) fn invalidate(&self, pos: Vector2<i32>) {
        self.slots.remove(&pos);
    }

    fn reserve(&self, chunk: &SyncChunk, batch: bool) -> Arc<ChunkEncoding> {
        let pos = Vector2::new(chunk.x, chunk.z);
        if let Some(entry) = self.slots.get(&pos)
            && (!batch || matches!(entry.value(), CachedChunk::Batch(_)))
            && let Some(slot) = entry.matching(chunk)
        {
            return slot;
        }

        let mut entry = self
            .slots
            .entry(pos)
            .or_insert_with(|| CachedChunk::Direct(Weak::new()));
        if let Some(slot) = entry.matching(chunk) {
            if batch && matches!(entry.value(), CachedChunk::Direct(_)) {
                *entry = CachedChunk::Batch(slot.clone());
            }
            return slot;
        }
        let slot = Arc::new(ChunkEncoding {
            source: Arc::downgrade(chunk),
            payload: OnceLock::new(),
            frame: ChunkFrameSlot::default(),
        });
        *entry = if batch {
            CachedChunk::Batch(slot.clone())
        } else {
            CachedChunk::Direct(Arc::downgrade(&slot))
        };
        slot
    }

    fn current(&self, pos: Vector2<i32>, slot: &Arc<ChunkEncoding>) -> bool {
        self.slots
            .get(&pos)
            .is_some_and(|entry| match entry.value() {
                CachedChunk::Batch(current) => Arc::ptr_eq(current, slot),
                CachedChunk::Direct(current) => current.as_ptr() == Arc::as_ptr(slot),
            })
    }
}

pub(crate) struct DirectChunk {
    chunk: SyncChunk,
    slot: Arc<ChunkEncoding>,
    rules: Option<Arc<AntiXray>>,
}

impl DirectChunk {
    pub(crate) fn prepare(
        chunk: SyncChunk,
        raw_cache: &ChunkPacketCache,
        rules: Option<&Arc<AntiXray>>,
    ) -> Self {
        let cache = raw_cache.for_view(rules.map(Arc::as_ref));
        Self {
            slot: cache.reserve(&chunk, false),
            chunk,
            rules: rules.cloned(),
        }
    }

    pub(crate) fn encode(
        self,
        raw_cache: &ChunkPacketCache,
        loaded: &LoadedChunks,
        biome_zoom_seed: i64,
        has_skylight: bool,
    ) -> (Vector2<i32>, Option<EncodedChunk>) {
        let pos = Vector2::new(self.chunk.x, self.chunk.z);
        let rules = self.rules.as_deref();
        let cache = raw_cache.for_view(rules);
        // A tick may have cleared the cache while this job waited in the compute pool.
        let slot = if cache.current(pos, &self.slot) {
            self.slot
        } else {
            cache.reserve(&self.chunk, false)
        };
        (
            pos,
            encode_chunk(
                &self.chunk,
                loaded,
                biome_zoom_seed,
                has_skylight,
                rules,
                Some(&slot),
            )
            .map(|(revision, payload, missing)| EncodedChunk {
                position: pos,
                payload,
                missing,
                chunk_ref: Arc::downgrade(&self.chunk),
                slot: Some(slot),
                revision,
            }),
        )
    }
}

fn encode_chunk(
    chunk: &ChunkData,
    loaded: &LoadedChunks,
    biome_zoom_seed: i64,
    has_skylight: bool,
    anti_xray: Option<&AntiXray>,
    slot: Option<&ChunkEncoding>,
) -> Option<EncodedChunkPayload> {
    let encode = || {
        let revision = chunk.packet_revision();
        let biomes = CachedChunkBiomeResolver::new(chunk, loaded, biome_zoom_seed).fill_sections();
        CChunkData::new(chunk, &biomes, has_skylight)
            .encode(loaded, anti_xray)
            .inspect_err(|err| error!("Failed to write chunk data: {err:?}"))
            .ok()
            .map(|(payload, missing)| (revision, payload, missing))
    };
    // Only Rayon workers enter the initializer, after releasing the cache shard.
    slot.map_or_else(encode, |slot| match slot.payload.get_or_init(encode) {
        Some((revision, payload, missing)) if *revision == chunk.packet_revision() => {
            Some((*revision, payload.clone(), missing.clone()))
        }
        Some(_) => encode(),
        None => None,
    })
}

impl PreparedChunk {
    fn encode(
        &self,
        batch: &PreparedBatch,
        raw_cache: Option<&ChunkPacketCache>,
        anti_xray: Option<&AntiXray>,
    ) -> Option<EncodedChunk> {
        let slot = raw_cache.map(|cache| cache.for_view(anti_xray).reserve(&self.chunk, true));
        let (revision, payload, missing) = encode_chunk(
            &self.chunk,
            &batch.loaded_chunks,
            batch.biome_zoom_seed,
            batch.has_skylight,
            anti_xray,
            slot.as_deref(),
        )?;
        Some(EncodedChunk {
            position: self.position,
            payload,
            missing,
            slot,
            chunk_ref: Arc::downgrade(&self.chunk),
            revision,
        })
    }
}

/// A committed Bedrock chunk plus the token identifying this dispatch of it.
pub struct DispatchedChunk {
    pub position: Vector2<i32>,
    pub chunk: SyncChunk,
    pub delivery_token: u64,
}

/// What [`ChunkSender::commit_batch`] queued for a Java client.
#[derive(Default)]
pub struct JavaCommit {
    /// Queued and ready: nothing can cancel these any more.
    pub sent: Vec<Vector2<i32>>,
    /// Queued, but the writer can still drop them.
    /// Not ready until settled with [`ChunkSender::mark_delivered`] / [`ChunkSender::fail_delivery`].
    pub awaiting: Vec<JavaDelivery>,
    /// The batch's `CChunkBatchEnd`, when the writer can still drop it.
    pub batch_end: Option<JavaBatchEnd>,
}

/// A Java batch end awaiting the writer's delivery result.
pub struct JavaBatchEnd {
    written: tokio::sync::oneshot::Receiver<bool>,
    sender_state: Arc<()>,
}

impl JavaBatchEnd {
    /// Returns the sender state whose slot must be released if the writer dropped the end.
    pub async fn wait_for_unsent(self) -> Option<Arc<()>> {
        (self.written.await != Ok(true)).then_some(self.sender_state)
    }
}

pub struct JavaDelivery {
    pub position: Vector2<i32>,
    pub delivery_token: u64,
    /// `true` once written, `false` when cancelled.
    pub written: tokio::sync::oneshot::Receiver<bool>,
}

/// Why a committed chunk did not reach the client.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeliveryFailure {
    /// Cancelled `ChunkSend` or `PacketSentEvent` -> parked, offered again after
    /// `CANCELLED_RETRY_TICKS`.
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
    pub(crate) view: Option<Weak<AntiXray>>,
    pub(crate) missing_faces: Vec<(Vector2<i32>, ChunkEdges)>,
    pub failed: Vec<(Vector2<i32>, DeliveryFailure)>,
}

impl ChunkSendOutcome {
    pub(crate) fn record_java_send(&mut self, pos: Vector2<i32>, missing: ChunkEdges) {
        self.sent.push(pos);
        if !missing.faces.is_empty() {
            self.missing_faces.push((pos, missing));
        }
    }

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
    pub loaded_chunks: Arc<LoadedChunks>,
    pub biome_zoom_seed: i64,
    pub has_skylight: bool,
    pub epoch_snapshot: u32,
    /// Client protocol, only for batch flow -> chunks are always encoded as `CURRENT_MC_VERSION`.
    pub target_version: JavaMinecraftVersion,
}

#[derive(Clone)]
pub struct EncodedChunk {
    pub position: Vector2<i32>,
    pub payload: Bytes,
    pub chunk_ref: Weak<ChunkData>,
    pub(super) missing: ChunkEdges,
    slot: Option<Arc<ChunkEncoding>>,
    revision: (u64, u64),
}

impl EncodedChunk {
    pub(super) fn frame_slot(&self, threshold: Option<usize>) -> Option<&ChunkFrameSlot> {
        if self.payload.len() < threshold? {
            return None;
        }
        let slot = self.slot.as_ref()?;
        let (_, source, _) = slot.payload.get()?.as_ref()?;
        // The public payload may have been replaced between encoding and commit.
        std::ptr::eq(source.as_ref(), self.payload.as_ref()).then_some(&slot.frame)
    }

    #[must_use]
    pub fn is_fresh_for(&self, candidate: &PreparedChunk) -> bool {
        // The Weak keeps this allocation's address reserved even after unload.
        self.position == candidate.position
            && self.chunk_ref.as_ptr() == Arc::as_ptr(&candidate.chunk)
            && self.revision == candidate.chunk.packet_revision()
    }

    pub(super) fn is_stale(&self) -> bool {
        self.chunk_ref
            .upgrade()
            .is_none_or(|chunk| chunk.packet_revision() != self.revision)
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
enum CenterChunk {
    Sending(Weak<()>),
    Sent(Weak<ChunkData>),
}

#[derive(Debug)]
struct DeferredReveals {
    rules: Weak<AntiXray>,
    source: Weak<ChunkData>,
    // Reveals follow the current target. Changes and covers require the original state.
    positions: FxHashMap<BlockPos, Option<BlockStateId>>,
}

impl DeferredReveals {
    // Reuse the held palette guard. Re-entering a read lock can deadlock behind a writer.
    // An unpublished face conceals the block, but a busy neighbor needs another tick.
    fn try_hidden(
        rules: &AntiXray,
        loaded: &LoadedChunks,
        palettes: &[BlockPalette],
        min_y: i32,
        block: BlockPos,
    ) -> Option<bool> {
        let faces = rules.local_faces(palettes, min_y, block);
        if faces.open != 0 {
            return Some(false);
        }
        for face in BlockDirection::all() {
            if faces.edges & (1 << face as u8) == 0 {
                continue;
            }
            let neighbor = block.offset(face.to_offset());
            let adjacent = match loaded.try_get(&neighbor.chunk_position()) {
                TryResult::Present(entry) => entry.value().clone(),
                TryResult::Absent => continue,
                TryResult::Locked => return None,
            };
            let outside = adjacent.section.block_sections.try_read().ok()?;
            if AntiXray::palette_state(&outside, adjacent.section.min_y, neighbor)
                .is_some_and(|id| !rules.is_solid(id))
            {
                return Some(false);
            }
        }
        Some(true)
    }
}

#[derive(Debug)]
struct ChunkUpdateWrite {
    chunk: Vector2<i32>,
    written: tokio::sync::oneshot::Receiver<bool>,
    entities: Box<[(BlockPos, BlockStateId)]>,
}

#[derive(Debug)]
pub struct ChunkSender {
    pub pending_chunks: FxHashSet<Vector2<i32>>,
    sent_chunks: FxHashSet<Vector2<i32>>,
    /// Only active rules affect the view. A slow client must not retain an obsolete packet cache.
    anti_xray: Option<Weak<AntiXray>>,
    center: Option<(Vector2<i32>, CenterChunk)>,
    /// Only held chunks with replacements on an unpublished neighbor's face.
    missing_faces: FxHashMap<Vector2<i32>, ChunkEdges>,
    /// Neighbor notifications coalesce until the original chunk is ready.
    ready_faces: FxHashMap<Vector2<i32>, MissingFaces>,
    // Only for reveals that overlapped a chunk send. Never retain the encoded payload.
    deferred_reveals: FxHashMap<Vector2<i32>, DeferredReveals>,
    /// Only packet plugins can cancel a correction after it enters the writer.
    update_writes: Vec<ChunkUpdateWrite>,
    /// Committed Bedrock chunks whose packets are still being encoded.
    awaiting_delivery: FxHashMap<Vector2<i32>, AwaitingDelivery>,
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
    /// Identity of the sender state that owns the in-flight Java batch slots.
    sender_state: Arc<()>,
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
            anti_xray: None,
            center: None,
            missing_faces: FxHashMap::default(),
            ready_faces: FxHashMap::default(),
            deferred_reveals: FxHashMap::default(),
            update_writes: Vec::new(),
            awaiting_delivery: FxHashMap::default(),
            encode_failures: FxHashMap::default(),
            parked_chunks: FxHashMap::default(),
            park_queue: VecDeque::new(),
            batch_tick: 0,
            next_delivery_token: 0,
            sender_state: Arc::new(()),
            in_flight_batches: 0,
            desired_rate: INITIAL_CHUNKS_PER_TICK,
            send_quota: 0.0,
            max_in_flight: 1,
        }
    }

    pub fn reset(&mut self) {
        self.pending_chunks.clear();
        self.sent_chunks.clear();
        self.anti_xray = None;
        self.center = None;
        self.missing_faces.clear();
        self.ready_faces.clear();
        self.deferred_reveals.clear();
        self.update_writes.clear();
        self.awaiting_delivery.clear();
        self.encode_failures.clear();
        self.parked_chunks.clear();
        self.park_queue.clear();
        self.sender_state = Arc::new(());
        self.in_flight_batches = 0;
        self.send_quota = 0.0;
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

    /// Bedrock chunks become ready once `send_chunks` has queued them. Returns the
    /// positions that became ready: a position re-enqueued since its dispatch holds a
    /// newer token and stays not ready until that dispatch completes.
    pub fn mark_delivered(&mut self, deliveries: &[(Vector2<i32>, u64)]) -> Vec<Vector2<i32>> {
        let mut delivered = Vec::with_capacity(deliveries.len());
        for &(pos, token) in deliveries {
            let Some(awaiting) = self.awaiting_delivery.get_mut(&pos) else {
                continue;
            };
            if awaiting.token == token {
                self.awaiting_delivery.remove(&pos);
                self.encode_failures.remove(&pos);
                delivered.push(pos);
            } else if let Some(i) = awaiting.earlier.iter().position(|&t| t == token) {
                // A superseded dispatch queued the chunk, so the client holds a copy now
                awaiting.earlier.swap_remove(i);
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

    fn clear_edges(&mut self, pos: Vector2<i32>) {
        self.missing_faces.remove(&pos);
        self.ready_faces.remove(&pos);
        self.update_writes.retain(|write| write.chunk != pos);
    }

    /// The future owns the only strong reference. Dropping it releases the batch path
    /// even on cancellation, without holding the sender lock across a writer await.
    pub(crate) fn reserve_center(&mut self, pos: Vector2<i32>) -> Arc<()> {
        // A same-world respawn can replace a held center with different decoys.
        // Keep a retry pending if the writer defers or the future is cancelled.
        if self.is_chunk_sent(&pos) {
            self.clear_edges(pos);
            self.enqueue_chunk(pos);
        }
        let token = Arc::new(());
        self.center = Some((pos, CenterChunk::Sending(Arc::downgrade(&token))));
        token
    }

    pub(crate) fn center_in_flight(&self) -> bool {
        matches!(&self.center, Some((_, CenterChunk::Sending(token))) if token.strong_count() != 0)
    }

    pub(crate) fn owns_center(&self, token: &Arc<()>) -> bool {
        matches!(&self.center, Some((_, CenterChunk::Sending(active))) if active.as_ptr() == Arc::as_ptr(token))
    }

    pub(crate) fn finish_center(&mut self, pos: Vector2<i32>, chunk: &SyncChunk) {
        self.mark_sent_out_of_band(pos);
        self.center = Some((pos, CenterChunk::Sent(Arc::downgrade(chunk))));
    }

    /// The center's publication can arrive even after its last edge was resolved.
    pub(crate) fn tracks_chunk_source(&self, pos: Vector2<i32>, source: &Weak<ChunkData>) -> bool {
        if let Some((center, CenterChunk::Sent(sent))) = &self.center
            && *center == pos
            && sent.ptr_eq(source)
        {
            return true;
        }
        self.missing_faces
            .get(&pos)
            .is_some_and(|edges| edges.source.ptr_eq(source))
    }

    pub(crate) fn track_missing_faces(
        &mut self,
        pos: Vector2<i32>,
        missing: ChunkEdges,
        loaded: &LoadedChunks,
    ) {
        // A notification can precede this commit if the packet was cached or awaited the writer.
        let faces = missing.faces;
        self.ready_faces.remove(&pos);
        if self.missing_faces.insert(pos, missing).is_some() {
            // Two out-of-band packets can settle in a different order from their
            // wire order. A fresh masked copy resolves which decoys the client sees.
            self.missing_faces.remove(&pos);
            self.pending_chunks.insert(pos);
            return;
        }
        for (face, dx, dz) in MissingFaces::DIRECTIONS {
            if faces.contains(face) {
                self.check_face(pos, face, pos.add_raw(dx, dz), loaded);
            }
        }
    }

    pub(crate) fn neighbor_loaded(&mut self, neighbor: Vector2<i32>, loaded: &LoadedChunks) {
        if !self.missing_faces.is_empty() {
            for (face, dx, dz) in MissingFaces::DIRECTIONS {
                self.check_face(neighbor.add_raw(-dx, -dz), face, neighbor, loaded);
            }
        }
    }

    fn check_face(
        &mut self,
        pos: Vector2<i32>,
        face: MissingFaces,
        adjacent: Vector2<i32>,
        loaded: &LoadedChunks,
    ) {
        if self
            .missing_faces
            .get(&pos)
            .is_some_and(|missing| missing.faces.contains(face))
            && loaded.contains_key(&adjacent)
        {
            *self.ready_faces.entry(pos).or_default() |= face;
        }
    }

    /// A pending replacement can overwrite a reveal even when the player holds an older copy.
    pub(crate) fn defer_reveals(
        &mut self,
        chunk: Vector2<i32>,
        changes: &[(BlockPos, BlockStateId)],
        reveals: &[(BlockPos, BlockStateId)],
        covers: &[(BlockPos, BlockStateId)],
        rules: &Arc<AntiXray>,
        source: &SyncChunk,
    ) -> bool {
        let sending_center = matches!(&self.center, Some((pos, CenterChunk::Sending(token)))
            if *pos == chunk && token.strong_count() != 0);
        if !sending_center
            && (self.anti_xray.is_none()
                || (!self.pending_chunks.contains(&chunk)
                    && !self.awaiting_delivery.contains_key(&chunk)))
        {
            return !self.is_chunk_sent(&chunk);
        }
        let pending = self
            .deferred_reveals
            .entry(chunk)
            .or_insert_with(|| DeferredReveals {
                rules: Arc::downgrade(rules),
                source: Arc::downgrade(source),
                positions: FxHashMap::default(),
            });
        if pending.rules.as_ptr() != Arc::as_ptr(rules) {
            pending.positions.clear();
            pending.source = Arc::downgrade(source);
            pending.rules = Arc::downgrade(rules);
        }
        if pending.source.as_ptr() != Arc::as_ptr(source) {
            // A snapshot of a previous instance needs a fresh chunk after delivery.
            return true;
        }
        // At one section's worth of changes request a fresh copy instead of growing the queue.
        let updates = reveals.iter().map(|&(pos, _)| (pos, None)).chain(
            changes
                .iter()
                .chain(covers)
                .map(|&(pos, id)| (pos, Some(id))),
        );
        for (pos, expected) in updates {
            if pending.positions.len() == BlockPalette::VOLUME {
                break;
            }
            pending.positions.insert(pos, expected);
        }
        true
    }

    fn take_ready_reveals(
        &mut self,
        loaded: &LoadedChunks,
        updates: &mut Vec<(BlockPos, BlockStateId)>,
    ) {
        if self.deferred_reveals.is_empty() {
            return;
        }
        let Some(rules) = self.anti_xray.as_ref().and_then(Weak::upgrade) else {
            self.deferred_reveals.clear();
            return;
        };
        let mut budget = MAX_EDGE_SECTIONS_PER_TICK * BlockPalette::SIZE.pow(2);
        self.deferred_reveals.retain(|pos, pending| {
            if pending.rules.as_ptr() != Arc::as_ptr(&rules) {
                return false;
            }
            if self.pending_chunks.contains(pos)
                || self.awaiting_delivery.contains_key(pos)
                || self.parked_chunks.contains_key(pos)
            {
                return true;
            }
            if !self.sent_chunks.contains(pos) {
                return false;
            }
            let chunk = match loaded.try_get(pos) {
                TryResult::Present(entry) => entry.value().clone(),
                TryResult::Absent => return false,
                TryResult::Locked => return true,
            };
            if pending.source.as_ptr() != Arc::as_ptr(&chunk)
                || pending.positions.len() == BlockPalette::VOLUME
            {
                self.pending_chunks.insert(*pos);
                return false;
            }
            if pending.positions.len() > budget {
                return true;
            }
            let Ok(palettes) = chunk.section.block_sections.try_read() else {
                return true;
            };
            budget -= pending.positions.len();
            let min_y = chunk.section.min_y;
            pending.positions.retain(|&block, expected| {
                let Some(id) = AntiXray::palette_state(&palettes, min_y, block) else {
                    return false;
                };
                if expected.is_some_and(|state| id != state) {
                    return false;
                }
                let target = rules.protects(block, id);
                if target {
                    let Some(hidden) =
                        DeferredReveals::try_hidden(&rules, loaded, &palettes, min_y, block)
                    else {
                        return true;
                    };
                    if hidden {
                        if expected.is_some() {
                            updates.push((block, rules.cover(block)));
                        }
                        return false;
                    }
                }
                if target || expected.is_some() {
                    updates.push((block, id));
                }
                false
            });
            !pending.positions.is_empty()
        });
    }

    fn take_edge_updates(&mut self, loaded: &LoadedChunks) -> Vec<(BlockPos, BlockStateId)> {
        let mut updates = Vec::new();
        if self.ready_faces.is_empty() {
            return updates;
        }
        let Some(rules) = self.anti_xray.as_ref().and_then(Weak::upgrade) else {
            return updates;
        };
        let mut budget = MAX_EDGE_SECTIONS_PER_TICK;
        self.ready_faces.retain(|pos, ready| {
            if !self.sent_chunks.contains(pos)
                || self.pending_chunks.contains(pos)
                || self.parked_chunks.contains_key(pos)
            {
                return false;
            }
            if budget == 0 || self.awaiting_delivery.contains_key(pos) {
                return true;
            }
            let Some(edges) = self.missing_faces.get_mut(pos) else {
                return false;
            };
            let chunk = match loaded.try_get(pos) {
                TryResult::Present(entry) => entry.value().clone(),
                TryResult::Absent => return false,
                TryResult::Locked => return true,
            };
            if edges.source.as_ptr() != Arc::as_ptr(&chunk) {
                self.pending_chunks.insert(*pos);
                self.missing_faces.remove(pos);
                return false;
            }
            let start = updates.len();
            let multiple = ready.bits().count_ones() > 1;
            for (face, dx, dz) in MissingFaces::DIRECTIONS {
                if !ready.contains(face) {
                    continue;
                }
                if budget == 0 {
                    break;
                }
                let adjacent = pos.add_raw(dx, dz);
                // An unloaded neighbor will notify us again. A busy palette needs a retry.
                let neighbor = match loaded.try_get(&adjacent) {
                    TryResult::Present(entry) => Some(entry.value().clone()),
                    TryResult::Absent => None,
                    TryResult::Locked => continue,
                };
                if let Some(neighbor) = neighbor {
                    match edges.resolve(&rules, &chunk, &neighbor, face, &mut budget, &mut updates)
                    {
                        EdgeResult::Done => {}
                        EdgeResult::Retry => continue,
                        EdgeResult::Resend => {
                            updates.truncate(start);
                            self.pending_chunks.insert(*pos);
                            self.missing_faces.remove(pos);
                            return false;
                        }
                    }
                }
                ready.remove(face);
            }
            if multiple {
                updates[start..].sort_unstable_by_key(|(pos, _)| pos.0.y);
            }
            if edges.faces.is_empty() {
                self.missing_faces.remove(pos);
            }
            !ready.is_empty()
        });
        updates
    }

    pub(crate) fn flush_chunk_updates(
        &mut self,
        loaded: &LoadedChunks,
        client: &JavaClient,
        world: &Arc<World>,
    ) -> Vec<(BlockPos, BlockStateId)> {
        let mut entities = Vec::new();
        if self.ready_faces.is_empty()
            && self.update_writes.is_empty()
            && self.deferred_reveals.is_empty()
        {
            return entities;
        }
        let mut cancelled = Vec::new();
        self.update_writes
            .retain_mut(|write| match write.written.try_recv() {
                Ok(true) => {
                    entities.extend_from_slice(&write.entities);
                    false
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => true,
                _ => {
                    cancelled.push(write.chunk);
                    false
                }
            });
        for pos in cancelled {
            if !self.parked_chunks.contains_key(&pos) {
                self.park(pos);
            }
        }
        let mut updates = self.take_edge_updates(loaded);
        let edge_count = updates.len();
        self.take_ready_reveals(loaded, &mut updates);
        let has_reveals = updates.len() != edge_count;
        if has_reveals {
            let key = |(p, _): &(BlockPos, BlockStateId)| {
                let chunk = p.chunk_position();
                (chunk.x, chunk.y, p.0.y, p.0.x, p.0.z)
            };
            if edge_count == 0 {
                updates.sort_unstable_by_key(key);
            } else {
                // Keep the later rechecked change when it overlaps a provisional edge.
                updates.rotate_left(edge_count);
                updates.sort_by_key(key);
                updates.dedup_by_key(|(pos, _)| *pos);
            }
        }
        for section in updates
            .chunk_by(|(a, _), (b, _)| chunk_section_from_pos(a) == chunk_section_from_pos(b))
        {
            let chunk = section[0].0.chunk_position();
            let data = if let &[(pos, id)] = section {
                client.serialize_packet(&CBlockUpdate::new(pos, i32::from(id.as_u16()).into()))
            } else {
                client.serialize_packet(&CMultiBlockUpdate::new(section))
            };
            let revealed_entities = section
                .iter()
                .copied()
                .filter(|(_, id)| has_reveals && id.to_block().has_block_entity());
            let enqueued = data.map_or_else(
                |_| Enqueued::Dropped,
                |data| {
                    let check = world.block_state_publication_check(Arc::from(section));
                    client.try_enqueue_packet_data_tracked_guarded(data, None, None, check, None)
                },
            );
            match enqueued {
                Enqueued::Queued => entities.extend(revealed_entities),
                Enqueued::Tracked(written) => self.update_writes.push(ChunkUpdateWrite {
                    chunk,
                    written,
                    entities: revealed_entities.collect(),
                }),
                Enqueued::Dropped => {
                    self.pending_chunks.insert(chunk);
                }
            }
        }
        entities
    }

    pub(crate) fn sync_anti_xray(&mut self, rules: Option<&Arc<AntiXray>>) {
        if self.anti_xray.as_ref().map(Weak::as_ptr) == rules.map(Arc::as_ptr) {
            return;
        }
        self.anti_xray = rules.map(Arc::downgrade);
        self.missing_faces.clear();
        self.ready_faces.clear();
        self.update_writes.clear();
        // Keep existing delivery tokens and plugin retry delays. The normal batch quota
        // drains these positions, including any old packets still waiting on the writer.
        self.resend_sent_chunks();
    }

    pub(crate) fn resend_sent_chunks(&mut self) {
        for &pos in &self.sent_chunks {
            if !self.parked_chunks.contains_key(&pos) {
                self.pending_chunks.insert(pos);
            }
        }
    }

    pub fn unload_chunk(&mut self, client: &ClientPlatform, pos: Vector2<i32>) {
        if self
            .center
            .as_ref()
            .is_some_and(|(center, _)| *center == pos)
        {
            self.center = None;
        }
        self.clear_edges(pos);
        self.deferred_reveals.remove(&pos);
        self.pending_chunks.remove(&pos);
        self.awaiting_delivery.remove(&pos);
        self.encode_failures.remove(&pos);
        self.parked_chunks.remove(&pos);
        if self.sent_chunks.remove(&pos)
            && let ClientPlatform::Java(java_client) = client
            && !java_client.is_closed()
        {
            java_client.try_send_packet(&CUnloadChunk::new(pos.x, pos.y));
        }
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
            has_skylight: level.world_gen.load().dimension().has_skylight,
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

                candidate.encode(batch, None, None)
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
        cache: &DashMap<Vector2<i32>, EncodedChunk>,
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

                let encoded = candidate.encode(batch, None, None)?;
                cache.insert(pos, encoded.clone());
                Some(encoded)
            })
            .collect()
    }

    pub(crate) fn encode_batch_for(
        batch: &PreparedBatch,
        raw_cache: &ChunkPacketCache,
        anti_xray: Option<&AntiXray>,
    ) -> Vec<EncodedChunk> {
        batch
            .chunks
            .par_iter()
            .filter_map(|candidate| candidate.encode(batch, Some(raw_cache), anti_xray))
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

    /// Java chunks a `PacketSentEvent` handler can still cancel on the writer settle like
    /// Bedrock ones, through [`Self::mark_delivered`] / [`Self::fail_delivery`]; the rest
    /// are ready once queued.
    pub fn commit_batch(
        &mut self,
        batch: &PreparedBatch,
        encoded_chunks: &[EncodedChunk],
        client: &ClientPlatform,
        current_epoch: u32,
    ) -> JavaCommit {
        self.commit_batch_with_compression(batch, encoded_chunks, client, current_epoch, None)
    }

    pub(crate) fn commit_batch_with_compression(
        &mut self,
        batch: &PreparedBatch,
        encoded_chunks: &[EncodedChunk],
        client: &ClientPlatform,
        current_epoch: u32,
        threshold: Option<usize>,
    ) -> JavaCommit {
        let mut commit = JavaCommit::default();
        if current_epoch != batch.epoch_snapshot {
            return commit;
        }

        self.settle_unencoded(batch, encoded_chunks);
        if encoded_chunks.is_empty() {
            return commit;
        }

        let version = batch.target_version;

        let batch_start = match client {
            ClientPlatform::Java(java_client) if version >= JavaMinecraftVersion::V_1_20_2 => {
                let Some(start) = java_client.try_enqueue_chunk_batch_start() else {
                    return commit;
                };
                Some(start)
            }
            _ => None,
        };

        for chunk in encoded_chunks {
            if chunk.is_stale() {
                continue;
            }
            if !self.pending_chunks.remove(&chunk.position) {
                continue;
            }

            let enqueued = match client {
                ClientPlatform::Java(java_client) => java_client
                    .try_enqueue_chunk_packet_data_tracked(
                        chunk.payload.clone(),
                        batch_start.as_ref(),
                        chunk.frame_slot(threshold),
                    ),
                ClientPlatform::Bedrock(_) => {
                    client.try_enqueue_packet(chunk.payload.clone());
                    Enqueued::Queued
                }
                ClientPlatform::SimulatedPlayer(_) => Enqueued::Queued,
            };
            match enqueued {
                Enqueued::Queued => {
                    self.encode_failures.remove(&chunk.position);
                    // This copy reaches the client, whatever an earlier tracked one does.
                    self.awaiting_delivery.remove(&chunk.position);
                    self.sent_chunks.insert(chunk.position);
                    commit.sent.push(chunk.position);
                }
                Enqueued::Tracked(written) => {
                    let delivery_token = self.begin_delivery(chunk.position);
                    commit.awaiting.push(JavaDelivery {
                        position: chunk.position,
                        delivery_token,
                        written,
                    });
                }
                // Not queued (closed, buffer full) -> offered again later
                Enqueued::Dropped => {
                    self.park(chunk.position);
                    continue;
                }
            }
            self.clear_edges(chunk.position);
            if !chunk.missing.faces.is_empty() {
                self.track_missing_faces(
                    chunk.position,
                    chunk.missing.clone(),
                    &batch.loaded_chunks,
                );
            }
        }

        let queued_count = commit.sent.len() + commit.awaiting.len();
        // A started batch is always closed. The client acks every `CChunkBatchEnd` it receives,
        // so only a queued one counts as in flight; one a handler cancels is released again.
        if let (ClientPlatform::Java(java_client), Some(start)) = (client, batch_start.as_ref()) {
            commit.batch_end = self.record_batch_end(
                java_client.try_enqueue_chunk_batch_end(start, queued_count as u16),
            );
        }
        // Charge queued chunks even if the writer later drops them.
        self.send_quota -= queued_count as f32;

        commit
    }

    fn record_batch_end(&mut self, enqueued: Enqueued) -> Option<JavaBatchEnd> {
        let batch_end = match enqueued {
            Enqueued::Dropped => return None,
            Enqueued::Queued => None,
            Enqueued::Tracked(written) => Some(JavaBatchEnd {
                written,
                sender_state: self.sender_state.clone(),
            }),
        };
        self.in_flight_batches = self.in_flight_batches.saturating_add(1);
        batch_end
    }

    /// Releases the slot for an unwritten batch end that belongs to the current sender state.
    pub fn release_unsent_batch(&mut self, sender_state: &Arc<()>) {
        if Arc::ptr_eq(&self.sender_state, sender_state) {
            self.in_flight_batches = self.in_flight_batches.saturating_sub(1);
        }
    }

    /// Marks `pos` sent but not ready until the returned token is settled.
    fn begin_delivery(&mut self, pos: Vector2<i32>) -> u64 {
        let delivery_token = self.next_delivery_token;
        self.next_delivery_token += 1;
        let (held_before, earlier) = match self.awaiting_delivery.remove(&pos) {
            Some(mut previous) => {
                previous.earlier.push(previous.token);
                (previous.held_before, previous.earlier)
            }
            None => (self.sent_chunks.contains(&pos), Vec::new()),
        };
        self.sent_chunks.insert(pos);
        self.awaiting_delivery.insert(
            pos,
            AwaitingDelivery {
                token: delivery_token,
                held_before,
                earlier,
            },
        );
        delivery_token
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

            let delivery_token = self.begin_delivery(candidate.position);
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
    use crate::net::java::chunk_data::anti_xray::AntiXraySettings;
    use pumpkin_config::world::AntiXrayConfig;
    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::position::BlockPos;

    #[test]
    fn anti_xray_keeps_raw_and_masked_chunk_packets_separate() {
        let batch = batch_for(Vector2::new(-1, -1), 0);
        let chunk = &batch.chunks[0].chunk;
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] =
            BlockPalette::Homogeneous(Block::STONE.default_state.id);
        let stone = ChunkSender::encode_batch_shared(&batch, &DashMap::new());

        chunk
            .section
            .set_block_absolute_y(3, 4, 5, Block::CHEST.default_state.id);
        chunk
            .section
            .set_block_absolute_y(8, 4, 5, Block::DIAMOND_ORE.default_state.id);
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", "minecraft:chest".to_string());
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .insert(BlockPos::new(-13, 4, -11), nbt);
        let rules = AntiXray::new(
            &AntiXrayConfig {
                enabled: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )
        .unwrap();
        let cache = ChunkPacketCache::default();
        let raw = ChunkSender::encode_batch_for(&batch, &cache, None);
        let masked = ChunkSender::encode_batch_for(&batch, &cache, Some(&rules));
        assert_ne!(raw[0].payload, masked[0].payload);
        assert_eq!(masked[0].payload, stone[0].payload);
        assert_eq!(
            ChunkSender::encode_batch_for(&batch, &cache, None)[0].payload,
            raw[0].payload
        );
        assert_eq!(
            ChunkSender::encode_batch_shared(&batch, &DashMap::new())[0].payload,
            raw[0].payload
        );
    }

    #[test]
    fn anti_xray_corrects_only_provisional_faces_when_the_neighbor_arrives() {
        let pos = Vector2::new(-1, -2);
        let east = pos.add_raw(1, 0);
        let batch = batch_for(pos, 0);
        let chunk = &batch.chunks[0].chunk;
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] =
            BlockPalette::Homogeneous(Block::STONE.default_state.id);
        chunk.section.set_block_absolute_y(
            BlockPalette::SIZE - 1,
            4,
            3,
            Block::DIAMOND_ORE.default_state.id,
        );
        let settings = AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        );
        let rules = settings.rules.as_deref().unwrap();
        batch.loaded_chunks.insert(pos, chunk.clone());
        let raw = ChunkPacketCache::default();
        let packet = ChunkSender::encode_batch_for(&batch, &raw, Some(rules))
            .pop()
            .unwrap();
        assert_eq!(packet.missing.faces, MissingFaces::EAST);
        let mut sender = ChunkSender::new();
        sender.sync_anti_xray(settings.rules.as_ref());
        sender.mark_sent_out_of_band(pos);
        sender.track_missing_faces(pos, packet.missing.clone(), &batch.loaded_chunks);
        sender.neighbor_loaded(pos.add_raw(-1, 0), &batch.loaded_chunks);
        assert!(sender.pending_chunks.is_empty());

        let neighbor = ChunkData::empty_sync(east.x, east.y);
        neighbor
            .section
            .set_block_absolute_y(0, 4, 3, Block::STONE.default_state.id);
        batch.loaded_chunks.insert(east, neighbor.clone());
        sender.neighbor_loaded(east, &batch.loaded_chunks);
        assert!(sender.pending_chunks.is_empty());
        assert!(sender.take_edge_updates(&batch.loaded_chunks).is_empty());
        assert!(sender.missing_faces.is_empty());

        batch.loaded_chunks.remove(&east);
        sender.track_missing_faces(pos, packet.missing.clone(), &batch.loaded_chunks);
        neighbor
            .section
            .set_block_absolute_y(0, 4, 3, Block::AIR.default_state.id);
        batch.loaded_chunks.insert(east, neighbor);
        sender.neighbor_loaded(east, &batch.loaded_chunks);
        // Both an existing viewer and a late consumer of the cached packet get one cell.
        let ore = [(
            BlockPos::new(-1, 4, -29),
            Block::DIAMOND_ORE.default_state.id,
        )];
        assert_eq!(sender.take_edge_updates(&batch.loaded_chunks), ore);
        sender.track_missing_faces(pos, packet.missing.clone(), &batch.loaded_chunks);
        assert_eq!(sender.take_edge_updates(&batch.loaded_chunks), ore);
        assert!(sender.pending_chunks.is_empty());
        rules.encoded_chunks.clear();
        let corrected = ChunkSender::encode_batch_for(&batch, &raw, Some(rules))
            .pop()
            .unwrap();
        assert_ne!(corrected.payload, packet.payload);
        assert_eq!(
            corrected.payload,
            ChunkSender::encode_batch_for(&batch, &raw, None)[0].payload
        );
        assert!(corrected.missing.faces.is_empty());

        // A chest requires the chunk's block entity snapshot, even if the mask was for ore.
        chunk
            .section
            .set_block_absolute_y(15, 4, 3, Block::CHEST.default_state.id);
        sender.track_missing_faces(pos, packet.missing, &batch.loaded_chunks);
        assert!(sender.take_edge_updates(&batch.loaded_chunks).is_empty());
        assert!(sender.pending_chunks.contains(&pos));
    }

    #[test]
    fn anti_xray_retries_openings_and_reveals_only_for_the_delivered_view() {
        let pos = Vector2::new(-1, 0);
        let batch = batch_for(pos, 0);
        let loaded = &batch.loaded_chunks;
        let chunk = &batch.chunks[0].chunk;
        let ore = (BlockPos::new(-2, 4, 5), Block::DIAMOND_ORE.default_state.id);
        let opening = (ore.0.up(), Block::AIR.default_state.id);
        chunk.section.set_block_absolute_y(14, 4, 5, ore.1);
        loaded.insert(pos, chunk.clone());
        let settings = AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        );
        let rules = settings.rules.as_ref().unwrap();
        let mut sender = ChunkSender::new();
        sender.sync_anti_xray(Some(rules));
        let mut updates = Vec::new();
        let token = sender.begin_delivery(pos);
        assert!(sender.defer_reveals(pos, &[opening], &[ore], &[], rules, chunk));
        sender.fail_delivery(&[(pos, token, DeliveryFailure::Cancelled)]);
        sender.take_ready_reveals(loaded, &mut updates);
        assert!(updates.is_empty());
        sender.batch_tick += CANCELLED_RETRY_TICKS;
        sender.release_parked();
        sender.mark_sent_out_of_band(pos);
        sender.take_ready_reveals(loaded, &mut updates);
        assert_eq!(updates.len(), 2);
        assert!(updates.contains(&opening) && updates.contains(&ore));

        sender.enqueue_chunk(pos);
        assert!(sender.defer_reveals(pos, &[], &[ore], &[], rules, chunk));
        sender.sync_anti_xray(None);
        sender.mark_sent_out_of_band(pos);
        updates.clear();
        sender.take_ready_reveals(loaded, &mut updates);
        assert!(updates.is_empty());
    }

    #[test]
    fn anti_xray_rechecks_deferred_changes_after_an_opening_is_filled() {
        let pos = Vector2::new(0, 0);
        let batch = batch_for(pos, 0);
        let loaded = &batch.loaded_chunks;
        let chunk = &batch.chunks[0].chunk;
        let east = ChunkData::empty_sync(1, 0);
        let stone = Block::STONE.default_state.id;
        let ore = Block::DIAMOND_ORE.default_state.id;
        let chest = Block::CHEST.default_state.id;
        let section = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[section] = BlockPalette::Homogeneous(stone);
        chunk.section.set_block_absolute_y(15, 4, 5, ore);
        chunk.section.set_block_absolute_y(15, 4, 6, ore);
        chunk.section.set_block_absolute_y(8, 4, 5, chest);
        east.section.set_block_absolute_y(0, 4, 6, stone);
        loaded.insert(pos, chunk.clone());
        loaded.insert(Vector2::new(1, 0), east.clone());
        let settings = AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        );
        let mut sender = ChunkSender::new();
        sender.sync_anti_xray(settings.rules.as_ref());
        sender.enqueue_chunk(pos);
        let changed = BlockPos::new(8, 4, 5);
        let covered = BlockPos::new(15, 4, 6);
        assert!(sender.defer_reveals(
            pos,
            &[(changed, chest)],
            &[(BlockPos::new(15, 4, 5), ore)],
            &[(covered, ore)],
            settings.rules.as_ref().unwrap(),
            chunk,
        ));
        east.section.set_block_absolute_y(0, 4, 5, stone);
        sender.mark_sent_out_of_band(pos);
        let mut updates = Vec::new();
        let busy = east.section.block_sections.write().unwrap();
        sender.take_ready_reveals(loaded, &mut updates);
        assert_eq!(updates, [(changed, stone)]);
        drop(busy);
        sender.take_ready_reveals(loaded, &mut updates);
        assert_eq!(updates, [(changed, stone), (covered, stone)]);
        assert!(sender.pending_chunks.is_empty());
    }

    #[test]
    fn anti_xray_layer_repairs_only_changed_edges_after_delivery() {
        check_edge_repairs(AntiXrayConfig::OBFUSCATE_LAYER);
    }

    #[test]
    fn anti_xray_per_block_repairs_only_changed_edges_after_delivery() {
        check_edge_repairs(AntiXrayConfig::OBFUSCATE);
    }

    fn check_edge_repairs(engine_mode: u8) {
        let pos = Vector2::new(-1, -1);
        let batch = batch_for(pos, 0);
        let loaded = &batch.loaded_chunks;
        let chunk = &batch.chunks[0].chunk;
        let stone = Block::STONE.default_state.id;
        let diamond = Block::DIAMOND_ORE.default_state.id;
        let air = Block::AIR.default_state.id;
        let zero = (-chunk.section.min_y) as usize / BlockPalette::SIZE;
        chunk.section.block_sections.write().unwrap()[zero - 1..=zero]
            .fill(BlockPalette::Homogeneous(stone));
        chunk.section.set_block_absolute_y(15, 0, 5, diamond);
        chunk.section.set_block_absolute_y(14, 0, 6, air);
        loaded.insert(pos, chunk.clone());
        let settings = AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                engine_mode,
                hidden_blocks: vec!["diamond_ore".into()],
                replacement_blocks: vec!["stone".into()],
                update_radius: 0,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        );
        let packet = ChunkSender::encode_batch_for(
            &batch,
            &ChunkPacketCache::default(),
            settings.rules.as_deref(),
        )
        .pop()
        .unwrap();
        let mut sender = ChunkSender::new();
        sender.sync_anti_xray(settings.rules.as_ref());
        let token = sender.begin_delivery(pos);
        let east = ChunkData::empty_sync(0, -1);
        east.section.block_sections.write().unwrap()[zero - 1..=zero]
            .fill(BlockPalette::Homogeneous(stone));
        // A corner, an unchanged decoy, an already exposed cell and a new opening.
        for (y, z) in [(-1, 15), (0, 5), (0, 6), (0, 7)] {
            east.section.set_block_absolute_y(0, y, z, air);
        }
        loaded.insert(Vector2::new(0, -1), east.clone());
        sender.track_missing_faces(pos, packet.missing, loaded);
        assert!(sender.tracks_chunk_source(pos, &Arc::downgrade(chunk)));
        let reloaded = ChunkData::empty_sync(pos.x, pos.y);
        assert!(!sender.tracks_chunk_source(pos, &Arc::downgrade(&reloaded)));
        assert!(sender.take_edge_updates(loaded).is_empty());
        sender.mark_delivered(&[(pos, token)]);
        let busy = east.section.block_sections.write().unwrap();
        assert!(sender.take_edge_updates(loaded).is_empty());
        drop(busy);
        assert_eq!(
            sender.take_edge_updates(loaded),
            [
                (BlockPos::new(-1, -1, -1), stone),
                (BlockPos::new(-1, 0, -9), stone),
            ]
        );
        let south = ChunkData::empty_sync(-1, 0);
        south.section.block_sections.write().unwrap()[zero - 1..=zero]
            .fill(BlockPalette::Homogeneous(stone));
        south.section.set_block_absolute_y(15, -1, 0, air);
        loaded.insert(Vector2::new(-1, 0), south);
        sender.neighbor_loaded(Vector2::new(-1, 0), loaded);
        assert!(sender.take_edge_updates(loaded).is_empty());
        assert!(sender.pending_chunks.is_empty());
    }

    #[test]
    fn anti_xray_shares_one_payload_until_chunk_reload_or_tick_end() {
        let rules = AntiXray::new(
            &AntiXrayConfig {
                enabled: true,
                engine_mode: AntiXrayConfig::OBFUSCATE,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        )
        .unwrap();
        let raw = ChunkPacketCache::default();
        let encode = |batch: &PreparedBatch| {
            ChunkSender::encode_batch_for(batch, &raw, Some(&rules))
                .pop()
                .unwrap()
        };
        let pos = Vector2::new(1, -1);
        let batch = batch_for(pos, 0);
        let (first, second) = rayon::join(|| encode(&batch), || encode(&batch));
        assert_eq!(first.payload.as_ptr(), second.payload.as_ptr());
        assert!(first.frame_slot(None).is_none());
        assert!(first.frame_slot(Some(first.payload.len() + 1)).is_none());
        let frame = first
            .frame_slot(Some(first.payload.len()))
            .unwrap()
            .subscribe(&first.payload);
        let same_frame = |chunk: &EncodedChunk| {
            Arc::ptr_eq(
                &frame,
                &chunk.frame_slot(Some(0)).unwrap().subscribe(&chunk.payload),
            )
        };
        assert!(same_frame(&second));

        let bypass = || {
            ChunkSender::encode_batch_for(&batch, &raw, None)
                .pop()
                .unwrap()
        };
        let (raw_first, raw_second) = rayon::join(bypass, bypass);
        assert_eq!(raw_first.payload.as_ptr(), raw_second.payload.as_ptr());
        assert_ne!(raw_first.payload.as_ptr(), first.payload.as_ptr());
        assert!(!same_frame(&raw_first));

        let reloaded = batch_for(pos, 0);
        let replacement = encode(&reloaded);
        assert!(replacement.is_fresh_for(&reloaded.chunks[0]));
        assert_ne!(first.payload.as_ptr(), replacement.payload.as_ptr());
        assert!(!same_frame(&replacement));
        let mut changed = first;
        changed.payload = raw_first.payload;
        assert!(changed.frame_slot(Some(0)).is_none());
        rules.encoded_chunks.clear();
        assert_ne!(
            replacement.payload.as_ptr(),
            encode(&reloaded).payload.as_ptr()
        );
    }

    #[test]
    fn anti_xray_direct_sends_share_only_live_work_or_the_current_batch() {
        let batch = batch_for(Vector2::new(1, -1), 0);
        let chunk = &batch.chunks[0].chunk;
        let cache = ChunkPacketCache::default();
        let settings = AntiXraySettings::new(
            AntiXrayConfig {
                enabled: true,
                engine_mode: AntiXrayConfig::OBFUSCATE_LAYER,
                ..Default::default()
            },
            &Dimension::OVERWORLD,
        );
        let rules = settings.rules.as_ref().unwrap();
        let direct = || DirectChunk::prepare(chunk.clone(), &cache, Some(rules));
        let encode = |job: DirectChunk| {
            job.encode(
                &cache,
                &batch.loaded_chunks,
                batch.biome_zoom_seed,
                batch.has_skylight,
            )
            .1
            .unwrap()
            .payload
        };

        // Both requests were queued before a worker picked up the first one.
        let (first, queued) = (direct(), direct());
        let payload = encode(first);
        assert_eq!(payload.as_ptr(), encode(queued).as_ptr());
        assert_ne!(payload.as_ptr(), encode(direct()).as_ptr());

        let pending = direct();
        let batched = ChunkSender::encode_batch_for(&batch, &cache, Some(rules));
        assert_eq!(batched[0].payload.as_ptr(), encode(pending).as_ptr());
        assert_eq!(batched[0].payload.as_ptr(), encode(direct()).as_ptr());
        let old = direct();
        rules.encoded_chunks.clear();
        chunk
            .section
            .set_block_absolute_y(2, 4, 5, Block::STONE.default_state.id);
        assert_ne!(batched[0].payload, encode(old));
    }

    #[test]
    fn anti_xray_refresh_keeps_in_flight_chunks_and_plugin_backoff() {
        let settings = |enabled, engine_mode| {
            Arc::new(AntiXraySettings::new(
                AntiXrayConfig {
                    enabled,
                    engine_mode,
                    ..Default::default()
                },
                &Dimension::OVERWORLD,
            ))
        };
        let mut sender = ChunkSender::new();
        let initial = settings(false, AntiXrayConfig::HIDE);
        sender.sync_anti_xray(initial.rules.as_ref());
        let held = Vector2::new(0, 0);
        let writing = Vector2::new(1, 0);
        let parked = Vector2::new(-1, 0);
        sender.mark_sent_out_of_band(held);
        let old_token = sender.begin_delivery(writing);
        sender.mark_sent_out_of_band(parked);
        sender.enqueue_chunk(parked);
        sender.cancel_pending(&batch_for(parked, 0), 0, &[parked]);

        sender.sync_anti_xray(settings(false, AntiXrayConfig::OBFUSCATE).rules.as_ref());
        assert!(sender.pending_chunks.is_empty());

        let enabled = settings(true, AntiXrayConfig::OBFUSCATE);
        sender.sync_anti_xray(enabled.rules.as_ref());
        sender.mark_delivered(&[(writing, old_token)]);
        assert_eq!(sender.pending_chunks, FxHashSet::from_iter([held, writing]));
        assert!(sender.is_chunk_ready(&held));
        sender.mark_sent_out_of_band(held);
        sender.sync_anti_xray(enabled.rules.as_ref());
        assert_eq!(sender.pending_chunks, FxHashSet::from_iter([writing]));

        sender.sync_anti_xray(settings(true, AntiXrayConfig::HIDE).rules.as_ref());
        assert_eq!(sender.pending_chunks, FxHashSet::from_iter([held, writing]));
        sender.mark_sent_out_of_band(held);
        sender.sync_anti_xray(initial.rules.as_ref());
        assert_eq!(sender.pending_chunks, FxHashSet::from_iter([held, writing]));
        sender.batch_tick += CANCELLED_RETRY_TICKS;
        sender.release_parked();
        assert!(sender.pending_chunks.contains(&parked));
    }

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
            has_skylight: true,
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
            has_skylight: true,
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
            has_skylight: true,
        };
        let mut first = ChunkSender::new();
        let mut second = ChunkSender::new();
        first.enqueue_chunk(position);
        second.enqueue_chunk(position);
        assert!(!first.is_chunk_ready(&position));
        assert!(!second.is_chunk_ready(&position));

        let first_dispatch = first.commit_bedrock_batch(&batch, 0);
        assert!(!first.is_chunk_ready(&position));
        first.mark_delivered(&[(position, first_dispatch[0].delivery_token)]);
        assert!(first.is_chunk_ready(&position));
        assert!(!second.is_chunk_ready(&position));

        let second_dispatch = second.commit_bedrock_batch(&batch, 0);
        assert!(!second.is_chunk_ready(&position));
        second.mark_delivered(&[(position, second_dispatch[0].delivery_token)]);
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

        let delivered = sender.mark_delivered(&[(position, stale[0].delivery_token)]);

        assert!(delivered.is_empty());
        assert!(!sender.is_chunk_ready(&position));
    }

    #[tokio::test]
    async fn stale_java_batch_end_cannot_release_a_slot_after_reset() {
        let mut sender = ChunkSender::new();
        let (old_writer, old_written) = tokio::sync::oneshot::channel();
        let old_end = sender
            .record_batch_end(Enqueued::Tracked(old_written))
            .unwrap();

        sender.reset();
        let (new_writer, new_written) = tokio::sync::oneshot::channel();
        let new_end = sender
            .record_batch_end(Enqueued::Tracked(new_written))
            .unwrap();

        old_writer.send(false).unwrap();
        sender.release_unsent_batch(&old_end.wait_for_unsent().await.unwrap());
        assert_eq!(sender.in_flight_batches, 1);

        new_writer.send(false).unwrap();
        sender.release_unsent_batch(&new_end.wait_for_unsent().await.unwrap());
        assert_eq!(sender.in_flight_batches, 0);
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
        let delivered = sender.mark_delivered(&[(position, first[0].delivery_token)]);
        assert!(delivered.is_empty());
        assert!(!sender.is_chunk_ready(&position));

        let delivered = sender.mark_delivered(&[(position, second[0].delivery_token)]);
        assert_eq!(delivered, vec![position]);
        assert!(sender.is_chunk_ready(&position));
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

        sender.mark_delivered(&[(position, first[0].delivery_token)]);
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
        sender.mark_delivered(&[(position, first[0].delivery_token)]);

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
        let delivered = sender.mark_delivered(&[(position, first[0].delivery_token)]);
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

        sender.mark_delivered(&[(position, first[0].delivery_token)]);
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
            has_skylight: true,
        }
    }
}
