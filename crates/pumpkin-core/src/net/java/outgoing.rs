//! Tick-thread enqueue is non-blocking; socket write/flush is a dedicated task.
//! Vanilla `suspendFlushing` / `resumeFlushing` write a game tick without flushing,
//! then `Connection.flushChannel` once so `CBlockEvent` and entity motion share a tick.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering},
};
use std::time::Duration;

use bytes::Bytes;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{
    MAX_PACKET_SIZE, PacketEncodeError,
    java::{
        client::play::CChunkBatchEnd,
        packet_encoder::{TCPNetworkEncoder, serialize_packet},
    },
};
use tokio::io::AsyncWrite;
use tokio::sync::{
    mpsc::{UnboundedReceiver, error::TryRecvError},
    oneshot,
};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::net::{MAX_PENDING_BYTES, decrement_pending_bytes};

/// Max wait for the disconnect flush (`kick_explicit`, writer drain on close).
pub const DISCONNECT_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// Fallback for bytes written while suspended when the hold ends without a `Flush`
const TICK_FLUSH_INTERVAL: Duration = Duration::from_millis(50);
const MAX_FRAME_BATCH_DATA_SIZE: usize = MAX_PACKET_SIZE as usize;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlushRequest {
    None,
    /// `send_packet_now` / `try_enqueue`. Vanilla `send(..., flush)` is false while suspended.
    IfNotSuspended,
    /// `Connection.flushChannel`. Always, including while still suspended.
    Always,
}

impl FlushRequest {
    const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Always, _) | (_, Self::Always) => Self::Always,
            (Self::IfNotSuspended, _) | (_, Self::IfNotSuspended) => Self::IfNotSuspended,
            (Self::None, Self::None) => Self::None,
        }
    }

    const fn should_flush(self, suspended: bool) -> bool {
        match self {
            Self::Always => true,
            Self::IfNotSuspended => !suspended,
            Self::None => false,
        }
    }
}

/// Each completion gets `true` once the packet is written, or `false` at once when a
/// [`Transform`] dropped it (a cancelled `PacketSentEvent`).
pub enum Completion {
    /// After `write_frame` into the `BufWriter`.
    Framed(oneshot::Sender<bool>),
    /// After the TCP flush. Disconnect: `close()` follows, so the flush must be done.
    /// Flushes also while suspended, else a kick awaited inside the tick waits on its own barrier.
    Flushed(oneshot::Sender<bool>),
}

/// What a [`Transform`] decided for its packet.
pub struct Transformed {
    /// The packet to send; `None` drops it.
    pub packet: Option<Bytes>,
    /// Packets to send right after it, already in the client's format. Sent even
    /// when the packet itself is dropped.
    pub extras: Vec<Bytes>,
}

type TransformFuture = Pin<Box<dyn Future<Output = Transformed> + Send>>;

/// Rewrites a queued packet just before it is framed.
///
/// Built where the packet is queued and run here, on the writer task, so a
/// plugin call (`PacketSentEvent`) never blocks the code that queued the
/// packet. That code is often the tick, holding world locks.
pub type Transform = Box<dyn FnOnce(Bytes) -> TransformFuture + Send>;

pub(in crate::net) struct ChunkBatch {
    started: AtomicBool,
    dropped_chunks: AtomicU16,
}

impl ChunkBatch {
    pub(super) const fn new(started: bool) -> Self {
        Self {
            started: AtomicBool::new(started),
            dropped_chunks: AtomicU16::new(0),
        }
    }

    pub(super) fn has_started(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }
}

pub(super) enum ChunkBatchPacket {
    Start(Arc<ChunkBatch>),
    Chunk(Arc<ChunkBatch>),
    End(Arc<ChunkBatch>, u16),
}

impl ChunkBatchPacket {
    pub(super) fn has_started(&self) -> bool {
        match self {
            Self::Start(batch) | Self::Chunk(batch) | Self::End(batch, _) => batch.has_started(),
        }
    }

    fn prepare(&self, data: &mut Bytes) -> bool {
        match self {
            Self::Start(_) => true,
            Self::Chunk(batch) => batch.has_started(),
            Self::End(batch, queued) => {
                if !batch.has_started() {
                    return false;
                }
                let dropped = batch.dropped_chunks.load(Ordering::Relaxed);
                if dropped > 0 {
                    let end = CChunkBatchEnd::new(queued.saturating_sub(dropped));
                    let Ok(updated) = serialize_packet(&end, &CURRENT_MC_VERSION) else {
                        return false;
                    };
                    *data = updated;
                }
                true
            }
        }
    }
}

pub(super) enum PacketGroup {
    Batch(Vec<Bytes>),
    Single,
    Bundle { observed: bool },
}

const MAX_BATCH_PACKETS: usize = 128;
const MAX_BATCH_PACKET_LEN: usize = 128;

#[derive(Default)]
pub(super) struct PacketBuffer {
    pub(super) holds: usize,
    writer_busy: bool,
    packets: Vec<Bytes>,
}

impl PacketBuffer {
    fn take(&mut self) -> Option<OutgoingPacket> {
        if self.packets.is_empty() {
            return None;
        }
        let packets = std::mem::take(&mut self.packets);
        Some(OutgoingPacket::Data {
            data: Bytes::new(),
            reserved: packets.iter().map(Bytes::len).sum(),
            group: PacketGroup::Batch(packets),
            transform: None,
            completion: None,
            chunk_batch: None,
        })
    }

    pub(super) fn submit(&mut self, client: &super::JavaClient) {
        let Some(batch) = self.take() else {
            return;
        };
        match client.outgoing_packet_queue_send.send(batch) {
            Ok(()) => self.writer_busy = true,
            Err(err) => {
                if let OutgoingPacket::Data { reserved, .. } = err.0 {
                    decrement_pending_bytes(&client.pending_bytes, reserved);
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct TickPackets {
    pub(super) flush_holds: AtomicUsize,
    buffer: Mutex<PacketBuffer>,
}

impl TickPackets {
    pub(super) fn lock(&self) -> MutexGuard<'_, PacketBuffer> {
        self.buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl super::JavaClient {
    /// Keep a single FIFO across region workers, the tick barrier and disconnects.
    pub(super) fn send_ordered(&self, packet: OutgoingPacket, batch: bool) -> bool {
        let mut buffer = self.tick_packets.lock();
        match packet {
            OutgoingPacket::Data {
                data,
                group: PacketGroup::Single,
                transform: None,
                completion: None,
                chunk_batch: None,
                ..
            } if batch
                && data.len() <= MAX_BATCH_PACKET_LEN
                && (buffer.writer_busy
                    || buffer.holds != 0
                    || self.tick_packets.flush_holds.load(Ordering::Acquire) != 0)
                && !self.outgoing_packet_queue_send.is_closed() =>
            {
                if buffer.packets.len() == MAX_BATCH_PACKETS {
                    buffer.submit(self);
                    buffer.packets.reserve(MAX_BATCH_PACKETS);
                }
                buffer.packets.push(data);
                true
            }
            other => {
                buffer.submit(self);
                buffer.writer_busy = self.outgoing_packet_queue_send.send(other).is_ok();
                buffer.writer_busy
            }
        }
    }

    /// Queues one or two small unobserved packets under a single `tick_packets` lock.
    pub(super) fn send_ordered_pair(&self, first: Bytes, second: Option<Bytes>) -> bool {
        let mut buffer = self.tick_packets.lock();
        if self.outgoing_packet_queue_send.is_closed() {
            return false;
        }
        let batch_ready = buffer.writer_busy
            || buffer.holds != 0
            || self.tick_packets.flush_holds.load(Ordering::Acquire) != 0;
        let small_first = first.len() <= MAX_BATCH_PACKET_LEN;
        let small_second = second
            .as_ref()
            .is_none_or(|data| data.len() <= MAX_BATCH_PACKET_LEN);
        if batch_ready && small_first && small_second {
            let needed = 1 + usize::from(second.is_some());
            if buffer.packets.len() + needed > MAX_BATCH_PACKETS {
                buffer.submit(self);
                buffer.packets.reserve(MAX_BATCH_PACKETS);
            }
            buffer.packets.push(first);
            if let Some(second) = second {
                buffer.packets.push(second);
            }
            return true;
        }
        buffer.submit(self);
        let outgoing = if let Some(second) = second {
            let reserved = first.len() + second.len();
            OutgoingPacket::Data {
                data: Bytes::new(),
                reserved,
                group: PacketGroup::Batch(vec![first, second]),
                transform: None,
                completion: None,
                chunk_batch: None,
            }
        } else {
            OutgoingPacket::normal(first)
        };
        buffer.writer_busy = self.outgoing_packet_queue_send.send(outgoing).is_ok();
        buffer.writer_busy
    }

    /// Queues a batch of small unobserved packets under a single `tick_packets` lock,
    /// splitting oversized batches into `MAX_BATCH_PACKETS`-bounded groups.
    /// Returns the number of bytes that were not enqueued (0 on full success).
    pub(super) fn send_ordered_batch(&self, packets: Vec<Bytes>, reserved: usize) -> usize {
        let mut buffer = self.tick_packets.lock();
        if self.outgoing_packet_queue_send.is_closed() {
            return reserved;
        }
        let batch_ready = buffer.writer_busy
            || buffer.holds != 0
            || self.tick_packets.flush_holds.load(Ordering::Acquire) != 0;
        if batch_ready && buffer.packets.len() + packets.len() <= MAX_BATCH_PACKETS {
            buffer.packets.extend(packets);
            return 0;
        }
        buffer.submit(self);
        if packets.len() <= MAX_BATCH_PACKETS {
            buffer.writer_busy = self
                .outgoing_packet_queue_send
                .send(OutgoingPacket::Data {
                    data: Bytes::new(),
                    reserved,
                    group: PacketGroup::Batch(packets),
                    transform: None,
                    completion: None,
                    chunk_batch: None,
                })
                .is_ok();
            return if buffer.writer_busy { 0 } else { reserved };
        }
        let mut remaining = reserved;
        let mut iter = packets.into_iter();
        while iter.len() > 0 {
            let chunk_len = iter.len().min(MAX_BATCH_PACKETS);
            let mut chunk = Vec::with_capacity(chunk_len);
            let mut chunk_bytes = 0usize;
            for packet in iter.by_ref().take(chunk_len) {
                chunk_bytes += packet.len();
                chunk.push(packet);
            }
            let sent = self
                .outgoing_packet_queue_send
                .send(OutgoingPacket::Data {
                    data: Bytes::new(),
                    reserved: chunk_bytes,
                    group: PacketGroup::Batch(chunk),
                    transform: None,
                    completion: None,
                    chunk_batch: None,
                })
                .is_ok();
            buffer.writer_busy = sent;
            if !sent {
                return remaining;
            }
            remaining = remaining.saturating_sub(chunk_bytes);
        }
        0
    }
}

pub(super) enum OutgoingPacket {
    Data {
        data: Bytes,
        /// Bytes counted in `pending_bytes` when the packet was queued. Released
        /// once it is written or dropped, whatever size a `Transform` gives it.
        reserved: usize,
        group: PacketGroup,
        transform: Option<Transform>,
        completion: Option<Completion>,
        chunk_batch: Option<ChunkBatchPacket>,
    },
    /// End-of-tick barrier (`Connection.flushChannel`).
    Flush,
}

struct FramePacket {
    data: Bytes,
    reserved: usize,
    group: PacketGroup,
    transform: Option<Transform>,
    completion: Option<Completion>,
    chunk_batch: Option<ChunkBatchPacket>,
}

impl FramePacket {
    fn payloads(&self) -> &[Bytes] {
        match &self.group {
            PacketGroup::Batch(batch) => batch,
            _ => std::slice::from_ref(&self.data),
        }
    }

    fn discard(self, ctx: &WriterCtx) {
        if let Some(ChunkBatchPacket::Chunk(batch)) = self.chunk_batch {
            batch.dropped_chunks.fetch_add(1, Ordering::Relaxed);
        }
        decrement_pending_bytes(&ctx.pending_bytes, self.reserved);
        complete_dropped(self.completion);
    }
}

impl OutgoingPacket {
    pub fn normal(data: Bytes) -> Self {
        Self::Data {
            reserved: data.len(),
            group: PacketGroup::Single,
            data,
            transform: None,
            completion: None,
            chunk_batch: None,
        }
    }

    pub fn high_priority(data: Bytes, completion: oneshot::Sender<bool>) -> Self {
        Self::Data {
            reserved: data.len(),
            group: PacketGroup::Single,
            data,
            transform: None,
            completion: Some(Completion::Framed(completion)),
            chunk_batch: None,
        }
    }

    pub fn flushed(data: Bytes, completion: oneshot::Sender<bool>) -> Self {
        Self::Data {
            reserved: data.len(),
            group: PacketGroup::Single,
            data,
            transform: None,
            completion: Some(Completion::Flushed(completion)),
            chunk_batch: None,
        }
    }

    /// Runs `transform` on the writer before the packet is framed.
    #[must_use]
    pub fn with_transform(mut self, transform: Option<Transform>) -> Self {
        if let Self::Data {
            transform: slot, ..
        } = &mut self
        {
            *slot = transform;
        }
        self
    }

    pub(super) fn with_chunk_batch(mut self, batch: ChunkBatchPacket) -> Self {
        if let Self::Data { chunk_batch, .. } = &mut self {
            *chunk_batch = Some(batch);
        }
        self
    }

    fn ingest(self, flush_request: &mut FlushRequest, packets: &mut VecDeque<FramePacket>) {
        match self {
            Self::Flush => *flush_request = flush_request.merge(FlushRequest::Always),
            Self::Data {
                data,
                reserved,
                group,
                transform,
                completion,
                chunk_batch,
            } => {
                *flush_request = flush_request.merge(FlushRequest::IfNotSuspended);
                packets.push_back(FramePacket {
                    data,
                    reserved,
                    group,
                    transform,
                    completion,
                    chunk_batch,
                });
            }
        }
    }
}

/// The writer's answer for a packet queued with a completion. `reentrant`: the
/// writer was already running a `Transform` when the packet was queued, so this is
/// that transform's handler sending to its own player. The writer only gets to the
/// packet after the handler returns, so it counts as written once queued.
pub async fn wait_for_write(
    reentrant: bool,
    completion: oneshot::Receiver<bool>,
) -> Result<bool, oneshot::error::RecvError> {
    if reentrant {
        return Ok(true);
    }
    completion.await
}

/// Written: `Framed` releases now, `Flushed` waits for the TCP flush.
fn complete(completion: Option<Completion>, on_flush: &mut Vec<oneshot::Sender<bool>>) {
    match completion {
        Some(Completion::Framed(completion)) => {
            let _ = completion.send(true);
        }
        Some(Completion::Flushed(completion)) => on_flush.push(completion),
        None => {}
    }
}

/// Dropped: nothing to write or flush, so both release now.
fn complete_dropped(completion: Option<Completion>) {
    if let Some(Completion::Framed(completion) | Completion::Flushed(completion)) = completion {
        let _ = completion.send(false);
    }
}

/// Keeps the flag set while the writer runs a packet handler, including during close.
struct ActiveTransform<'a>(&'a AtomicBool);

impl<'a> ActiveTransform<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self(flag)
    }
}

impl Drop for ActiveTransform<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

async fn transform_packet<W: AsyncWrite + Unpin>(
    mut packet: FramePacket,
    transform: Transform,
    ready: &mut VecDeque<FramePacket>,
    writer: &mut TCPNetworkEncoder<W>,
    state: &mut FlushState,
    ctx: &WriterCtx,
) -> Option<()> {
    // A handler sending to this client cannot wait on its own writer.
    // Assembling an unobserved bundle cannot reenter the writer.
    let active = (!matches!(packet.group, PacketGroup::Bundle { observed: false }))
        .then(|| ActiveTransform::new(&ctx.in_transform));
    let transformed = transform(std::mem::take(&mut packet.data));
    tokio::pin!(transformed);
    let Transformed {
        packet: data,
        extras,
    } = tokio::select! {
        biased;
        () = ctx.close_token.cancelled() => {
            // The close deadline still bounds the handler, but the completed prefix can flush now.
            state.flush_pending(writer, ctx).await.ok()?;
            transformed.await
        }
        result = &mut transformed => result,
    };
    drop(active);
    if matches!(packet.group, PacketGroup::Bundle { .. }) {
        debug_assert!(packet.completion.is_none() && packet.chunk_batch.is_none());
        // Reserve the entire transformed group before emitting its opening delimiter.
        let len = data.iter().chain(&extras).map(Bytes::len).sum::<usize>();
        let growth = len.saturating_sub(packet.reserved);
        if growth > 0 && reserve(growth, ctx).is_none() {
            packet.discard(ctx);
            return Some(());
        }
        decrement_pending_bytes(&ctx.pending_bytes, packet.reserved.saturating_sub(len));
        ready.extend(data.into_iter().chain(extras).map(|data| FramePacket {
            reserved: data.len(),
            data,
            group: PacketGroup::Single,
            transform: None,
            completion: None,
            chunk_batch: None,
        }));
        return Some(());
    }
    if let Some(data) = data {
        // A bigger replacement counts its growth, under the same limit.
        let growth = data.len().saturating_sub(packet.reserved);
        if growth > 0 && reserve(growth, ctx).is_none() {
            packet.discard(ctx);
            return Some(());
        }
        packet.reserved += growth;
        packet.data = data;
        if let Some(ChunkBatchPacket::Start(batch)) = &packet.chunk_batch {
            batch.started.store(true, Ordering::Relaxed);
        }
        ready.push_back(packet);
    } else {
        packet.discard(ctx);
    }
    for extra in extras {
        let Some(reserved) = reserve(extra.len(), ctx) else {
            break;
        };
        ready.push_back(FramePacket {
            data: extra,
            reserved,
            group: PacketGroup::Single,
            transform: None,
            completion: None,
            chunk_batch: None,
        });
    }
    Some(())
}

/// Counts bytes in `pending_bytes` under `MAX_PENDING_BYTES`. `None` (and the
/// connection closed) on overflow.
pub(super) fn reserve_bytes(
    pending_bytes: &AtomicUsize,
    close_token: &CancellationToken,
    id: u64,
    len: usize,
) -> Option<usize> {
    let new_bytes = pending_bytes
        .fetch_add(len, Ordering::AcqRel)
        .saturating_add(len);
    if new_bytes <= MAX_PENDING_BYTES {
        return Some(len);
    }
    decrement_pending_bytes(pending_bytes, len);
    if !close_token.is_cancelled() {
        warn!(
            "Client {} outbound packet buffer overflow ({} bytes > {} bytes). Closing connection.",
            id, new_bytes, MAX_PENDING_BYTES
        );
        close_token.cancel();
    }
    None
}

fn reserve(len: usize, ctx: &WriterCtx) -> Option<usize> {
    reserve_bytes(&ctx.pending_bytes, &ctx.close_token, ctx.id, len)
}

/// A single oversized packet is framed alone.
fn take_frame_batch(packets: &mut VecDeque<FramePacket>) -> Vec<FramePacket> {
    let mut batch = Vec::new();
    let mut data_len = 0usize;

    while let Some(packet) = packets.pop_front() {
        let len = match packet.group {
            PacketGroup::Batch(_) => packet.reserved,
            _ => packet.data.len(),
        };
        let next_len = data_len.saturating_add(len);
        if !batch.is_empty() && next_len > MAX_FRAME_BATCH_DATA_SIZE {
            packets.push_front(packet);
            break;
        }

        data_len = next_len;
        batch.push(packet);
    }

    batch
}

fn frame_packet_batch<W: AsyncWrite + Unpin>(
    mut writer: TCPNetworkEncoder<W>,
    batch: &[FramePacket],
) -> (TCPNetworkEncoder<W>, Vec<u8>, Option<PacketEncodeError>) {
    let mut frame = Vec::new();
    let mut frame_err = None;
    for data in batch.iter().flat_map(FramePacket::payloads) {
        if let Err(err) = writer.frame_packet(data, &mut frame) {
            frame_err = Some(err);
            break;
        }
    }
    (writer, frame, frame_err)
}

/// Minimum compressed-batch payload size before offloading to a blocking worker.
/// Smaller batches compress faster inline than paying blocking-pool dispatch overhead.
const COMPRESS_OFFLOAD_MIN_BYTES: usize = 4 * 1024;

fn compression_offload_semaphore() -> &'static Arc<tokio::sync::Semaphore> {
    static SEM: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    SEM.get_or_init(|| {
        let permits = std::thread::available_parallelism()
            .map_or(2, std::num::NonZeroUsize::get)
            .clamp(2, 16);
        Arc::new(tokio::sync::Semaphore::new(permits))
    })
}

/// Large compressing batches are framed on a bounded blocking task so Tokio workers
/// stay responsive without spawning unbounded blocking threads under high player counts.
async fn frame_batch_maybe_offload<W: AsyncWrite + Unpin + Send + 'static>(
    writer: TCPNetworkEncoder<W>,
    packet_batch: Vec<FramePacket>,
) -> Result<
    (
        TCPNetworkEncoder<W>,
        Vec<FramePacket>,
        Vec<u8>,
        Option<PacketEncodeError>,
    ),
    tokio::task::JoinError,
> {
    let mut compressing_bytes = 0usize;
    for data in packet_batch.iter().flat_map(FramePacket::payloads) {
        if writer.is_compressing_packet(data) {
            compressing_bytes += data.len();
            if compressing_bytes >= COMPRESS_OFFLOAD_MIN_BYTES {
                break;
            }
        }
    }

    if compressing_bytes >= COMPRESS_OFFLOAD_MIN_BYTES {
        let permit = compression_offload_semaphore()
            .clone()
            .acquire_owned()
            .await
            .ok();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let (writer, frame, frame_err) = frame_packet_batch(writer, &packet_batch);
            (writer, packet_batch, frame, frame_err)
        })
        .await
    } else {
        let (writer, frame, frame_err) = frame_packet_batch(writer, &packet_batch);
        Ok((writer, packet_batch, frame, frame_err))
    }
}

/// Shared, never mutated by the writer loop.
struct WriterCtx {
    close_token: CancellationToken,
    tick_packets: Arc<TickPackets>,
    pending_bytes: Arc<AtomicUsize>,
    /// Set while a `Transform` runs. Shared with the client's `send_and_wait`.
    in_transform: Arc<AtomicBool>,
    id: u64,
}

/// Reason flush left the writer loop.
enum FlushExit {
    /// `close()` during a stalled flush -> Buffer for `drain_on_close`.
    Closing,
    /// Socket error.
    Failed,
}

/// Flush, else leave the writer loop
/// drain on close / stop on socket error.
macro_rules! flush_or_exit {
    ($state:expr, $writer:expr, $ctx:expr) => {
        match $state.flush_until_close(&mut $writer, $ctx).await {
            Ok(()) => {}
            Err(FlushExit::Closing) => break,
            Err(FlushExit::Failed) => {
                $ctx.close_token.cancel();
                return;
            }
        }
    };
}

/// Write state between two TCP flushes.
struct FlushState {
    /// Written to the `BufWriter`, not flushed yet.
    unflushed: bool,
    /// Tokio clock so paused-time tests drive the 50ms fallback.
    last_tcp_flush: Instant,
    /// `Completion::Flushed` of written frames. Sent after the next successful flush.
    on_flush: Vec<oneshot::Sender<bool>>,
}

impl FlushState {
    fn new() -> Self {
        Self {
            unflushed: false,
            last_tcp_flush: Instant::now(),
            on_flush: Vec::new(),
        }
    }

    async fn flush_pending<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut TCPNetworkEncoder<W>,
        ctx: &WriterCtx,
    ) -> Result<(), PacketEncodeError> {
        if self.unflushed {
            if let Err(err) = writer.flush().await {
                if !ctx.close_token.is_cancelled() {
                    warn!("Failed to flush packets for client {}: {err}", ctx.id);
                }
                return Err(err);
            }
            self.unflushed = false;
            self.last_tcp_flush = Instant::now();
            for completion in self.on_flush.drain(..) {
                let _ = completion.send(true);
            }
        }
        Ok(())
    }

    async fn flush_until_close<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut TCPNetworkEncoder<W>,
        ctx: &WriterCtx,
    ) -> Result<(), FlushExit> {
        if !self.unflushed {
            return Ok(());
        }
        // Flush first: a `try_kick` racing this flush still gets out on a healthy socket.
        tokio::select! {
            biased;
            res = self.flush_pending(writer, ctx) => res.map_err(|_| FlushExit::Failed),
            // A stalled flush resumes in `drain_on_close` under the disconnect deadline.
            () = ctx.close_token.cancelled() => Err(FlushExit::Closing),
        }
    }

    fn should_flush_now(
        &self,
        flush_request: FlushRequest,
        disconnected: bool,
        ctx: &WriterCtx,
    ) -> bool {
        let suspended = ctx.tick_packets.flush_holds.load(Ordering::Acquire) != 0;
        let fallback_due =
            self.unflushed && !suspended && self.last_tcp_flush.elapsed() >= TICK_FLUSH_INTERVAL;
        !self.on_flush.is_empty()
            || flush_request.should_flush(suspended)
            || disconnected
            || fallback_due
    }
}

/// What woke the writer loop.
enum WriterStep {
    Packet(OutgoingPacket),
    /// 50ms elapsed with unflushed bytes.
    Flush,
    Stop,
}

async fn next_step(
    packet_receiver: &mut UnboundedReceiver<OutgoingPacket>,
    flush_interval: &mut tokio::time::Interval,
    state: &FlushState,
    ctx: &WriterCtx,
) -> WriterStep {
    // An idle viewer can receive a whole region's updates between ticks.
    // Check the tail under the send lock so the next producer either joins
    // this write or wakes the receiver. Earlier barriers always go first.
    if packet_receiver.is_empty() {
        let mut buffer = ctx.tick_packets.lock();
        if packet_receiver.is_empty() {
            if buffer.holds == 0
                && ctx.tick_packets.flush_holds.load(Ordering::Acquire) == 0
                && !ctx.close_token.is_cancelled()
                && let Some(batch) = buffer.take()
            {
                return WriterStep::Packet(batch);
            }
            buffer.writer_busy = false;
        }
    }

    // Order: close, packets, 50ms fallback.
    tokio::select! {
        biased;
        () = ctx.close_token.cancelled() => WriterStep::Stop,
        res = packet_receiver.recv() => res.map_or(WriterStep::Stop, WriterStep::Packet),
        _ = flush_interval.tick(), if state.unflushed
            && ctx.tick_packets.flush_holds.load(Ordering::Acquire) == 0 => WriterStep::Flush,
    }
}

fn drain_until_barrier(
    first: OutgoingPacket,
    packet_receiver: &mut UnboundedReceiver<OutgoingPacket>,
) -> (FlushRequest, VecDeque<FramePacket>, bool) {
    let mut flush_request = FlushRequest::None;
    let mut packets = VecDeque::new();
    let mut disconnected = false;
    match first {
        OutgoingPacket::Flush => flush_request = FlushRequest::Always,
        packet @ OutgoingPacket::Data { .. } => {
            packet.ingest(&mut flush_request, &mut packets);
            loop {
                match packet_receiver.try_recv() {
                    Ok(OutgoingPacket::Flush) => {
                        flush_request = flush_request.merge(FlushRequest::Always);
                        break;
                    }
                    Ok(packet) => packet.ingest(&mut flush_request, &mut packets),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
    }
    (flush_request, packets, disconnected)
}

async fn write_queued_frames<W: AsyncWrite + Unpin + Send + 'static>(
    mut writer: TCPNetworkEncoder<W>,
    packets: VecDeque<FramePacket>,
    state: &mut FlushState,
    ctx: &WriterCtx,
) -> Option<TCPNetworkEncoder<W>> {
    let mut ready = VecDeque::with_capacity(packets.len());
    for mut packet in packets {
        // The writer resolves batch packets in order, even across flush barriers.
        if let Some(batch) = &packet.chunk_batch
            && !batch.prepare(&mut packet.data)
        {
            packet.discard(ctx);
            continue;
        }
        if let Some(transform) = packet.transform.take() {
            writer = write_ready_frames(writer, &mut ready, state, ctx).await?;
            if !state.on_flush.is_empty() {
                state.flush_pending(&mut writer, ctx).await.ok()?;
            }
            transform_packet(packet, transform, &mut ready, &mut writer, state, ctx).await?;
        } else {
            ready.push_back(packet);
        }
    }
    write_ready_frames(writer, &mut ready, state, ctx).await
}

async fn write_ready_frames<W: AsyncWrite + Unpin + Send + 'static>(
    mut writer: TCPNetworkEncoder<W>,
    ready: &mut VecDeque<FramePacket>,
    state: &mut FlushState,
    ctx: &WriterCtx,
) -> Option<TCPNetworkEncoder<W>> {
    let (close_token, id) = (&ctx.close_token, ctx.id);
    while !ready.is_empty() {
        let frame_batch = take_frame_batch(ready);
        let (returned_writer, returned_batch, mut frame, frame_err) =
            match frame_batch_maybe_offload(writer, frame_batch).await {
                Ok(result) => result,
                Err(err) => {
                    if !close_token.is_cancelled() {
                        warn!("Packet framing task failed for client {id}: {err}");
                    }
                    return None;
                }
            };
        writer = returned_writer;

        if let Some(err) = frame_err {
            if !close_token.is_cancelled() {
                warn!("Failed to frame packet for client {id}: {err}");
            }
            return None;
        }

        if let Err(err) = writer.write_frame(&mut frame).await {
            if !close_token.is_cancelled() {
                warn!("Failed to send packet batch to client {id}: {err}");
            }
            return None;
        }

        let written_bytes: usize = returned_batch.iter().map(|packet| packet.reserved).sum();
        decrement_pending_bytes(&ctx.pending_bytes, written_bytes);

        // The frame is in the `BufWriter`
        state.unflushed = true;
        for packet in returned_batch {
            complete(packet.completion, &mut state.on_flush);
        }
    }

    Some(writer)
}

enum WriteOutcome<W: AsyncWrite + Unpin> {
    Open(TCPNetworkEncoder<W>),
    /// `close()` mid-write. Batch finished, drain gets the rest of the budget.
    Closing(TCPNetworkEncoder<W>, Instant),
    Failed,
}

/// `write_queued_frames`, raced against `close()`. On close the same future keeps
/// running under `DISCONNECT_FLUSH_TIMEOUT`: dropping `write_all` cuts a frame in half.
async fn write_or_close<W: AsyncWrite + Unpin + Send + 'static>(
    writer: TCPNetworkEncoder<W>,
    packets: VecDeque<FramePacket>,
    state: &mut FlushState,
    ctx: &WriterCtx,
) -> WriteOutcome<W> {
    let write = write_queued_frames(writer, packets, state, ctx);
    tokio::pin!(write);
    tokio::select! {
        biased;
        res = &mut write => res.map_or(WriteOutcome::Failed, WriteOutcome::Open),
        () = ctx.close_token.cancelled() => {
            let deadline = Instant::now() + DISCONNECT_FLUSH_TIMEOUT;
            match tokio::time::timeout_at(deadline, write).await {
                Ok(Some(writer)) => WriteOutcome::Closing(writer, deadline),
                // Stalled past the budget, or socket error.
                _ => WriteOutcome::Failed,
            }
        }
    }
}

pub(super) async fn run_outgoing_packet_writer<W: AsyncWrite + Unpin + Send + 'static>(
    mut packet_receiver: UnboundedReceiver<OutgoingPacket>,
    mut writer: TCPNetworkEncoder<W>,
    close_token: CancellationToken,
    tick_packets: Arc<TickPackets>,
    pending_bytes: Arc<AtomicUsize>,
    id: u64,
    in_transform: Arc<AtomicBool>,
) {
    let ctx = WriterCtx {
        close_token,
        tick_packets,
        pending_bytes,
        in_transform,
        id,
    };
    let mut state = FlushState::new();

    let mut flush_interval = tokio::time::interval(TICK_FLUSH_INTERVAL);
    flush_interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // `interval` fires immediately; skip so an empty connection is not flushed.
    flush_interval.tick().await;

    loop {
        if ctx.close_token.is_cancelled() {
            break;
        }

        let first = match next_step(&mut packet_receiver, &mut flush_interval, &state, &ctx).await {
            WriterStep::Packet(packet) => packet,
            WriterStep::Flush => {
                flush_or_exit!(state, writer, &ctx);
                continue;
            }
            WriterStep::Stop => break,
        };

        let (flush_request, packets_to_frame, disconnected) =
            drain_until_barrier(first, &mut packet_receiver);

        if !packets_to_frame.is_empty() {
            match write_or_close(writer, packets_to_frame, &mut state, &ctx).await {
                WriteOutcome::Open(returned) => writer = returned,
                WriteOutcome::Closing(returned, deadline) => {
                    drain_on_close(packet_receiver, returned, state, &ctx, deadline).await;
                    return;
                }
                WriteOutcome::Failed => {
                    ctx.close_token.cancel();
                    return;
                }
            }
        }

        if state.should_flush_now(flush_request, disconnected, &ctx) {
            flush_or_exit!(state, writer, &ctx);
        }

        if disconnected {
            break;
        }
    }

    let deadline = Instant::now() + DISCONNECT_FLUSH_TIMEOUT;
    drain_on_close(packet_receiver, writer, state, &ctx, deadline).await;
}

/// close only after the disconnect is sent. `try_kick` enqueues it and
/// closes at once, so frame and flush what was admitted before `close()`.
/// A write or flush stalled at close time resumes here. Socket errors return before this.
async fn drain_on_close<W: AsyncWrite + Unpin + Send + 'static>(
    mut packet_receiver: UnboundedReceiver<OutgoingPacket>,
    mut writer: TCPNetworkEncoder<W>,
    mut state: FlushState,
    ctx: &WriterCtx,
    deadline: Instant,
) {
    let tail = {
        let mut buffer = ctx.tick_packets.lock();
        packet_receiver.close();
        buffer.take()
    };
    let mut packets = VecDeque::new();
    // Closing: flushes once below, suspended or not.
    let mut flush_request = FlushRequest::None;
    while let Ok(packet) = packet_receiver.try_recv() {
        packet.ingest(&mut flush_request, &mut packets);
    }

    if let Some(tail) = tail {
        tail.ingest(&mut flush_request, &mut packets);
    }

    // Stalled peer give up like `kick_explicit`.
    let _ = tokio::time::timeout_at(deadline, async move {
        if !packets.is_empty() {
            writer = write_queued_frames(writer, packets, &mut state, ctx).await?;
        }
        state.flush_pending(&mut writer, ctx).await.ok()
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    fn buffered_client() -> (super::super::JavaClient, tokio::io::DuplexStream) {
        use crate::net::{
            GameProfile, PacketRateLimiter, PlayerConfig, java::pending::PendingConnection,
        };
        let (transport, peer) = tokio::io::duplex(65536);
        let (read, write) = tokio::io::split(transport);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            ([127, 0, 0, 1], 25565).into(),
            0,
            PacketRateLimiter::new(false, 0.0, 0.0),
            std::sync::Weak::new(),
        );
        let profile = GameProfile {
            id: uuid::Uuid::nil(),
            name: "Writer".into(),
            properties: arc_swap::ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        (
            super::super::JavaClient::from_pending(pending, profile, PlayerConfig::default()),
            peer,
        )
    }

    #[tokio::test]
    async fn small_tick_packets_share_queue_entries_and_keep_their_wire_order() {
        use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
        let (mut client, peer) = buffered_client();
        client.suspend_flushing();
        for id in 0..=128 {
            assert!(client.try_enqueue_raw_packet_direct(5, &[id]));
        }
        assert_eq!(client.outgoing_packet_queue_recv.as_ref().unwrap().len(), 1);
        assert_eq!(client.pending_bytes.load(Ordering::Acquire), 258);
        client.start_outgoing_packet_task();
        assert!(
            tokio::time::timeout(
                Duration::from_secs(3),
                client.wait_for_packet(Bytes::from_static(&[5, 129]))
            )
            .await
            .unwrap()
        );
        assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
        assert!(client.try_enqueue_raw_packet_direct(5, &[130]));
        client.flush_channel();
        assert!(client.try_enqueue_raw_packet_direct(5, &[131]));

        let mut reader = TCPNetworkDecoder::new(peer);
        tokio::time::timeout(Duration::from_secs(3), async {
            for id in 0..=130 {
                let packet = reader.get_raw_packet().await.unwrap();
                assert_eq!(packet.id, 5);
                assert_eq!(packet.payload.as_ref(), &[id]);
            }
            assert_eq!(client.pending_bytes.load(Ordering::Acquire), 2);
            client.close();
            let tail = reader.get_raw_packet().await.unwrap();
            assert_eq!(tail.payload.as_ref(), &[131]);
            assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_idle_viewer_drains_a_burst_without_another_tick_or_send() {
        use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;

        let (mut client, peer) = buffered_client();
        for id in 0..=255 {
            assert!(client.try_enqueue_raw_packet_direct(5, &[id]));
        }
        assert_eq!(client.outgoing_packet_queue_recv.as_ref().unwrap().len(), 2);
        client.start_outgoing_packet_task();
        let mut reader = TCPNetworkDecoder::new(peer);
        tokio::time::timeout(Duration::from_secs(3), async {
            for id in 0..=255 {
                let packet = reader.get_raw_packet().await.unwrap();
                assert_eq!(packet.payload.as_ref(), &[id]);
            }
            assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
            assert!(client.try_enqueue_raw_packet_direct(6, &[7]));
            assert_eq!(reader.get_raw_packet().await.unwrap().id, 6);
        })
        .await
        .unwrap();
        client.close();
    }

    #[tokio::test]
    async fn closed_writer_releases_the_buffered_prefix_and_the_failed_send() {
        let (mut client, _peer) = buffered_client();
        client.suspend_flushing();
        assert!(client.try_enqueue_raw_packet_direct(5, &[1]));
        drop(client.outgoing_packet_queue_recv.take());
        assert!(!client.try_enqueue_raw_packet_direct(5, &[2]));
        assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
        assert!(client.is_closed());
    }

    struct RecordingWriter {
        writes: Arc<std::sync::Mutex<Vec<u8>>>,
        flushes: Arc<AtomicUsize>,
    }

    impl AsyncWrite for RecordingWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            self.flushes.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// Writes land in the `BufWriter`, the TCP flush never finishes.
    struct StalledFlushWriter {
        flush_polls: Arc<AtomicUsize>,
    }

    impl AsyncWrite for StalledFlushWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            self.flush_polls.fetch_add(1, Ordering::SeqCst);
            Poll::Pending
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// Socket stalls until open: TCP flush always, writes unless `writes_pass`.
    #[derive(Default)]
    struct SocketGate {
        open: AtomicBool,
        writes_pass: bool,
        waker: std::sync::Mutex<Option<std::task::Waker>>,
        flushed: AtomicUsize,
    }

    impl SocketGate {
        fn stalled_flush() -> Arc<Self> {
            Arc::new(Self {
                writes_pass: true,
                ..Self::default()
            })
        }

        fn stalled_write() -> Arc<Self> {
            Arc::new(Self::default())
        }

        /// true once open, else parks waker
        fn poll_open(&self, cx: &Context<'_>) -> bool {
            *self
                .waker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cx.waker().clone());
            self.open.load(Ordering::SeqCst)
        }

        fn open(&self) {
            self.open.store(true, Ordering::SeqCst);
            let waker = self
                .waker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }

    struct GatedWriter {
        writes: Arc<std::sync::Mutex<Vec<u8>>>,
        gate: Arc<SocketGate>,
    }

    impl AsyncWrite for GatedWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            if !self.gate.writes_pass && !self.gate.poll_open(cx) {
                return Poll::Pending;
            }
            self.writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            if !self.gate.poll_open(cx) {
                return Poll::Pending;
            }
            self.gate.flushed.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    fn tick_packets(holds: usize) -> Arc<TickPackets> {
        Arc::new(TickPackets {
            flush_holds: AtomicUsize::new(holds),
            ..TickPackets::default()
        })
    }

    fn packet(n: u8) -> OutgoingPacket {
        OutgoingPacket::normal(Bytes::from(vec![n]))
    }

    async fn run_writer(
        rx: UnboundedReceiver<OutgoingPacket>,
        writes: Arc<std::sync::Mutex<Vec<u8>>>,
        flushes: Arc<AtomicUsize>,
        suspend: Arc<TickPackets>,
        close: CancellationToken,
    ) {
        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter { writes, flushes }),
            close,
            suspend,
            Arc::new(AtomicUsize::new(0)),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;
    }

    fn spawn_gated_writer(
        rx: UnboundedReceiver<OutgoingPacket>,
        writes: Arc<std::sync::Mutex<Vec<u8>>>,
        gate: Arc<SocketGate>,
        close: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(GatedWriter { writes, gate }),
            close,
            tick_packets(0),
            Arc::new(AtomicUsize::new(0)),
            0,
            Arc::new(AtomicBool::new(false)),
        ))
    }

    fn spawn_writer(
        rx: UnboundedReceiver<OutgoingPacket>,
        writes: Arc<std::sync::Mutex<Vec<u8>>>,
        flushes: Arc<AtomicUsize>,
        suspend: Arc<TickPackets>,
        close: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(run_writer(rx, writes, flushes, suspend, close))
    }

    fn transform(packet: Option<&'static [u8]>, extras: &'static [&'static [u8]]) -> Transform {
        Box::new(move |_| {
            Box::pin(async move {
                // A plugin call yields to the runtime before it answers.
                tokio::task::yield_now().await;
                Transformed {
                    packet: packet.map(Bytes::from_static),
                    extras: extras
                        .iter()
                        .map(|extra| Bytes::from_static(extra))
                        .collect(),
                }
            })
        })
    }

    #[tokio::test]
    async fn transforms_rewrite_packets_in_queue_order_before_framing() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pending = Arc::new(AtomicUsize::new(3));

        tx.send(packet(1).with_transform(Some(transform(Some(&[9]), &[]))))
            .unwrap();
        tx.send(packet(2)).unwrap();
        tx.send(packet(3).with_transform(Some(transform(Some(&[7]), &[]))))
            .unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            CancellationToken::new(),
            tick_packets(0),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;

        // Each frame is a length prefix and the packet.
        assert_eq!(*writes.lock().unwrap(), vec![1, 9, 1, 2, 1, 7]);
        assert_eq!(pending.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_transform_leaves_the_completed_prefix_ready_to_flush() {
        for (explicit_flush, close_while_stalled) in [(true, false), (false, false), (false, true)]
        {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
            let flushes = Arc::new(AtomicUsize::new(0));
            let close = CancellationToken::new();
            let in_transform = Arc::new(AtomicBool::new(false));
            let (framed_tx, mut framed_rx) = oneshot::channel();
            let (entered_tx, entered_rx) = oneshot::channel();
            let (release_tx, release_rx) = oneshot::channel();

            tx.send(
                OutgoingPacket::high_priority(Bytes::from_static(&[1]), framed_tx)
                    .with_transform(Some(transform(Some(&[1]), &[&[5]]))),
            )
            .unwrap();
            let mut flushed = if explicit_flush {
                let (flushed_tx, flushed_rx) = oneshot::channel();
                tx.send(OutgoingPacket::flushed(
                    Bytes::from_static(&[2]),
                    flushed_tx,
                ))
                .unwrap();
                Some(flushed_rx)
            } else {
                tx.send(packet(2)).unwrap();
                None
            };
            tx.send(packet(3).with_transform(Some(Box::new(move |data| {
                Box::pin(async move {
                    let _ = entered_tx.send(());
                    let _ = release_rx.await;
                    Transformed {
                        packet: Some(data),
                        extras: vec![Bytes::from_static(&[6])],
                    }
                })
            }))))
            .unwrap();
            tx.send(OutgoingPacket::Flush).unwrap();
            tx.send(packet(4)).unwrap();
            drop(tx);

            let writer = tokio::spawn(run_outgoing_packet_writer(
                rx,
                TCPNetworkEncoder::new(tokio::io::BufWriter::new(RecordingWriter {
                    writes: writes.clone(),
                    flushes: flushes.clone(),
                })),
                close.clone(),
                tick_packets(1),
                Arc::new(AtomicUsize::new(4)),
                0,
                in_transform.clone(),
            ));

            entered_rx.await.unwrap();
            assert_eq!(framed_rx.try_recv(), Ok(true));
            assert!(in_transform.load(Ordering::Acquire));
            if let Some(flushed) = &mut flushed {
                assert_eq!(flushed.try_recv(), Ok(true));
                assert_eq!(writes.lock().unwrap().as_slice(), &[1, 1, 1, 5, 1, 2]);
            } else {
                assert!(writes.lock().unwrap().is_empty());
            }

            if close_while_stalled {
                close.cancel();
            } else {
                release_tx.send(()).unwrap();
            }
            writer.await.unwrap();
            assert!(!in_transform.load(Ordering::Acquire));

            let expected: &[u8] = if close_while_stalled {
                &[1, 1, 1, 5, 1, 2]
            } else {
                &[1, 1, 1, 5, 1, 2, 1, 3, 1, 6, 1, 4]
            };
            assert_eq!(writes.lock().unwrap().as_slice(), expected);
            assert_eq!(
                flushes.load(Ordering::SeqCst),
                if close_while_stalled {
                    1
                } else {
                    2 + usize::from(explicit_flush)
                }
            );
        }
    }

    #[tokio::test]
    async fn dropped_packet_releases_its_bytes_and_completes() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pending = Arc::new(AtomicUsize::new(3));
        let (done_tx, done_rx) = oneshot::channel();

        tx.send(packet(1)).unwrap();
        let cancelled = transform(None, &[]);
        tx.send(
            OutgoingPacket::flushed(Bytes::from_static(&[2]), done_tx)
                .with_transform(Some(cancelled)),
        )
        .unwrap();
        tx.send(packet(3)).unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            CancellationToken::new(),
            tick_packets(0),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;

        assert_eq!(*writes.lock().unwrap(), vec![1, 1, 1, 3]);
        assert_eq!(pending.load(Ordering::SeqCst), 0);
        assert_eq!(
            done_rx.await,
            Ok(false),
            "a dropped packet must still complete, as not written"
        );
    }

    #[tokio::test]
    async fn chunk_data_and_end_require_their_batch_start() {
        for keep_start in [false, true] {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
            let pending = Arc::new(AtomicUsize::new(4));
            let start = Arc::new(ChunkBatch::new(false));
            let (chunk_tx, chunk_rx) = oneshot::channel();
            let (end_tx, end_rx) = oneshot::channel();

            tx.send(
                packet(1)
                    .with_transform(Some(transform(keep_start.then_some(&[1]), &[&[5]])))
                    .with_chunk_batch(ChunkBatchPacket::Start(start.clone())),
            )
            .unwrap();
            tx.send(OutgoingPacket::Flush).unwrap();
            tx.send(
                OutgoingPacket::high_priority(Bytes::from_static(&[2]), chunk_tx)
                    .with_transform(Some(transform(Some(&[2]), &[&[6]])))
                    .with_chunk_batch(ChunkBatchPacket::Chunk(start.clone())),
            )
            .unwrap();
            tx.send(
                OutgoingPacket::high_priority(Bytes::from_static(&[3]), end_tx)
                    .with_chunk_batch(ChunkBatchPacket::End(start, 1)),
            )
            .unwrap();
            tx.send(packet(4)).unwrap();
            drop(tx);

            run_outgoing_packet_writer(
                rx,
                TCPNetworkEncoder::new(RecordingWriter {
                    writes: writes.clone(),
                    flushes: Arc::new(AtomicUsize::new(0)),
                }),
                CancellationToken::new(),
                tick_packets(0),
                pending.clone(),
                0,
                Arc::new(AtomicBool::new(false)),
            )
            .await;

            let expected = if keep_start {
                vec![1, 1, 1, 5, 1, 2, 1, 6, 1, 3, 1, 4]
            } else {
                vec![1, 5, 1, 4]
            };
            assert_eq!(*writes.lock().unwrap(), expected);
            assert_eq!(chunk_rx.await, Ok(keep_start));
            assert_eq!(end_rx.await, Ok(keep_start));
            assert_eq!(pending.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn batch_end_counts_only_chunks_the_writer_keeps() {
        use pumpkin_data::packet::clientbound::play::CHUNK_BATCH_FINISHED;

        for keep_second_chunk in [false, true] {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
            let batch = Arc::new(ChunkBatch::new(true));
            let end = serialize_packet(&CChunkBatchEnd::new(2), &CURRENT_MC_VERSION).unwrap();
            let pending = Arc::new(AtomicUsize::new(3 + end.len()));
            let expected_count = u8::from(keep_second_chunk);
            let end_id = CHUNK_BATCH_FINISHED.0 as u8;

            tx.send(packet(1)).unwrap();
            tx.send(
                packet(2)
                    .with_transform(Some(transform(None, &[])))
                    .with_chunk_batch(ChunkBatchPacket::Chunk(batch.clone())),
            )
            .unwrap();
            tx.send(OutgoingPacket::Flush).unwrap();
            tx.send(
                packet(3)
                    .with_transform(Some(transform(keep_second_chunk.then_some(&[3]), &[])))
                    .with_chunk_batch(ChunkBatchPacket::Chunk(batch.clone())),
            )
            .unwrap();
            tx.send(
                OutgoingPacket::normal(end)
                    .with_chunk_batch(ChunkBatchPacket::End(batch, 2))
                    .with_transform(Some(Box::new(move |data| {
                        Box::pin(async move {
                            assert_eq!(data.as_ref(), &[end_id, expected_count]);
                            Transformed {
                                packet: Some(data),
                                extras: Vec::new(),
                            }
                        })
                    }))),
            )
            .unwrap();
            drop(tx);

            run_outgoing_packet_writer(
                rx,
                TCPNetworkEncoder::new(RecordingWriter {
                    writes: writes.clone(),
                    flushes: Arc::new(AtomicUsize::new(0)),
                }),
                CancellationToken::new(),
                tick_packets(0),
                pending.clone(),
                0,
                Arc::new(AtomicBool::new(false)),
            )
            .await;

            let mut expected = vec![1, 1];
            if keep_second_chunk {
                expected.extend([1, 3]);
            }
            expected.extend([2, end_id, expected_count]);
            assert_eq!(*writes.lock().unwrap(), expected);
            assert_eq!(pending.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn extra_packets_follow_their_packet_even_when_it_is_dropped() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pending = Arc::new(AtomicUsize::new(3));

        tx.send(packet(1).with_transform(Some(transform(Some(&[1]), &[&[5]]))))
            .unwrap();
        tx.send(packet(2).with_transform(Some(transform(None, &[&[6]]))))
            .unwrap();
        tx.send(packet(3)).unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            CancellationToken::new(),
            tick_packets(0),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;

        assert_eq!(*writes.lock().unwrap(), vec![1, 1, 1, 5, 1, 6, 1, 3]);
        assert_eq!(pending.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn bundle_overflow_never_writes_an_opening_delimiter()
    -> Result<(), Box<dyn std::error::Error>> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pending = Arc::new(AtomicUsize::new(MAX_PENDING_BYTES - 1));
        let close = CancellationToken::new();
        // Both payloads fit, but only one of the two delimiters would fit.
        tx.send(OutgoingPacket::Data {
            data: Bytes::from_static(&[1]),
            reserved: 2,
            group: PacketGroup::Bundle { observed: true },
            transform: Some(transform(Some(&[0]), &[&[1], &[2], &[0]])),
            completion: None,
            chunk_batch: None,
        })
        .map_err(|_| "writer stopped")?;
        drop(tx);
        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            close.clone(),
            tick_packets(0),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        assert!(close.is_cancelled());
        assert!(
            writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
        assert_eq!(pending.load(Ordering::SeqCst), MAX_PENDING_BYTES - 3);
        Ok(())
    }

    #[tokio::test]
    async fn extra_packets_over_the_buffer_limit_close_the_connection() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        // The queued packet's byte fills the buffer.
        let pending = Arc::new(AtomicUsize::new(MAX_PENDING_BYTES));
        let close = CancellationToken::new();
        let (done_tx, done_rx) = oneshot::channel();

        tx.send(
            OutgoingPacket::high_priority(Bytes::from_static(&[1]), done_tx)
                .with_transform(Some(transform(Some(&[1]), &[&[5], &[6]]))),
        )
        .unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            close.clone(),
            tick_packets(0),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;

        assert!(close.is_cancelled(), "overflow closes the connection");
        assert_eq!(*writes.lock().unwrap(), vec![1, 1]);
        assert_eq!(pending.load(Ordering::SeqCst), MAX_PENDING_BYTES - 1);
        assert_eq!(done_rx.await, Ok(true));
    }

    #[tokio::test]
    async fn bigger_replacement_over_the_buffer_limit_closes_the_connection() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        // The queued packet's byte fills the buffer; its replacement is two bytes.
        let pending = Arc::new(AtomicUsize::new(MAX_PENDING_BYTES));
        let close = CancellationToken::new();
        let (done_tx, done_rx) = oneshot::channel();

        tx.send(
            OutgoingPacket::high_priority(Bytes::from_static(&[1]), done_tx)
                .with_transform(Some(transform(Some(&[1, 2]), &[]))),
        )
        .unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            close.clone(),
            tick_packets(0),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;

        assert!(close.is_cancelled(), "overflow closes the connection");
        assert!(writes.lock().unwrap().is_empty());
        assert_eq!(pending.load(Ordering::SeqCst), MAX_PENDING_BYTES - 1);
        assert_eq!(done_rx.await, Ok(false));
    }

    #[tokio::test]
    async fn bigger_replacement_is_counted_until_written() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pending = Arc::new(AtomicUsize::new(1));

        tx.send(packet(1).with_transform(Some(transform(Some(&[1, 2, 3]), &[]))))
            .unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            CancellationToken::new(),
            tick_packets(0),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;

        assert_eq!(*writes.lock().unwrap(), vec![3, 1, 2, 3]);
        assert_eq!(pending.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_send_sees_its_own_packet_cancelled_while_the_writer_runs_it() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let in_transform = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();

        // Read before queueing, as `send_and_wait` does.
        let reentrant = in_transform.load(Ordering::Acquire);
        let (done_tx, done_rx) = oneshot::channel();
        tx.send(
            OutgoingPacket::high_priority(Bytes::from_static(&[1]), done_tx).with_transform(Some(
                Box::new(move |_| {
                    Box::pin(async move {
                        let _ = started_tx.send(());
                        let _ = release_rx.await;
                        Transformed {
                            packet: None,
                            extras: Vec::new(),
                        }
                    })
                }),
            )),
        )
        .unwrap();
        drop(tx);

        let writer = tokio::spawn(run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: Arc::new(std::sync::Mutex::new(Vec::new())),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            CancellationToken::new(),
            tick_packets(0),
            Arc::new(AtomicUsize::new(1)),
            0,
            in_transform.clone(),
        ));

        // The writer is now running this packet's own transform.
        started_rx.await.unwrap();
        assert!(in_transform.load(Ordering::Acquire));
        let wait = tokio::spawn(wait_for_write(reentrant, done_rx));
        release_tx.send(()).unwrap();

        assert_eq!(
            wait.await.unwrap(),
            Ok(false),
            "the cancel reaches the caller"
        );
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn a_send_from_a_running_handler_does_not_wait_on_the_writer() {
        let (_done_tx, done_rx) = oneshot::channel();
        // Queued while the writer runs a transform: never completed until it returns.
        let written = tokio::time::timeout(Duration::from_secs(1), wait_for_write(true, done_rx))
            .await
            .expect("must not wait on the writer");
        assert_eq!(written, Ok(true));
    }

    #[tokio::test]
    async fn writer_flags_a_running_transform() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let in_transform = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(AtomicBool::new(false));

        let (flag, seen_in) = (in_transform.clone(), seen.clone());
        tx.send(packet(1).with_transform(Some(Box::new(move |_| {
            Box::pin(async move {
                seen_in.store(flag.load(Ordering::Acquire), Ordering::Release);
                Transformed {
                    packet: Some(Bytes::from_static(&[1])),
                    extras: Vec::new(),
                }
            })
        }))))
        .unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: Arc::new(std::sync::Mutex::new(Vec::new())),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            CancellationToken::new(),
            tick_packets(0),
            Arc::new(AtomicUsize::new(1)),
            0,
            in_transform.clone(),
        )
        .await;

        assert!(seen.load(Ordering::Acquire), "set while the transform runs");
        assert!(!in_transform.load(Ordering::Acquire), "cleared after it");
    }

    #[tokio::test(start_paused = true)]
    async fn tick_barrier_flushes_once_not_every_sixty_four() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let suspend = tick_packets(0);
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

        for i in 0..200u8 {
            tx.send(packet(i)).unwrap();
        }
        tx.send(OutgoingPacket::Flush).unwrap();

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            flushes.load(Ordering::SeqCst),
            1,
            "200 packets plus a tick barrier must be one flush, not 200/64 batches"
        );

        drop(tx);
        close.cancel();
        writer.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn off_tick_enqueue_flushes_immediately() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let suspend = tick_packets(0);
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

        tx.send(packet(1)).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            flushes.load(Ordering::SeqCst),
            1,
            "keep-alive / pong outside the tick must not wait for the 50ms fallback"
        );

        drop(tx);
        close.cancel();
        writer.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn suspend_flushing_holds_the_fifty_ms_flush_until_resume() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let suspend = tick_packets(1);
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes, flushes.clone(), suspend.clone(), close.clone());

        tx.send(packet(1)).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            flushes.load(Ordering::SeqCst),
            0,
            "mid-tick 50ms timer must not flush while suspendFlushing is set"
        );

        suspend.flush_holds.store(0, Ordering::Release);
        tx.send(OutgoingPacket::Flush).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(flushes.load(Ordering::SeqCst), 1);

        drop(tx);
        close.cancel();
        writer.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn send_packet_now_does_not_flush_while_suspended() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let suspend = tick_packets(1);
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

        tx.send(packet(1)).unwrap();
        let (done_tx, done_rx) = oneshot::channel();
        tx.send(OutgoingPacket::high_priority(
            Bytes::from_static(&[2]),
            done_tx,
        ))
        .unwrap();
        tokio::time::timeout(Duration::from_millis(50), done_rx)
            .await
            .expect("send_packet_now must complete without waiting for tick-end flush")
            .expect("writer dropped");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            flushes.load(Ordering::SeqCst),
            0,
            "send_packet_now must not flush CBlockEvent / entity motion mid-tick"
        );

        tx.send(OutgoingPacket::Flush).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(flushes.load(Ordering::SeqCst), 1);

        drop(tx);
        close.cancel();
        writer.await.unwrap();
    }

    /// Unsuspended, `high_priority` requests a flush -> the completion is tied to
    /// `write_frame`, so a stalled TCP flush must not hold it back.
    #[tokio::test(start_paused = true)]
    async fn send_packet_now_completes_before_the_tcp_flush() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let flush_polls = Arc::new(AtomicUsize::new(0));
        let close = CancellationToken::new();

        let writer = tokio::spawn(run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(StalledFlushWriter {
                flush_polls: flush_polls.clone(),
            }),
            close.clone(),
            tick_packets(0),
            Arc::new(AtomicUsize::new(0)),
            0,
            Arc::new(AtomicBool::new(false)),
        ));

        let (done_tx, done_rx) = oneshot::channel();
        tx.send(OutgoingPacket::high_priority(
            Bytes::from_static(&[1]),
            done_tx,
        ))
        .unwrap();

        tokio::time::timeout(Duration::from_millis(50), done_rx)
            .await
            .expect("send_packet_now must not wait for the TCP flush")
            .expect("writer dropped");

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            flush_polls.load(Ordering::SeqCst),
            1,
            "the flush was attempted and is still pending"
        );

        // Close during the stall
        writer.abort();
    }

    /// `kick_explicit` closes on completion: must not fire while the frame sits in the buffer.
    #[tokio::test(start_paused = true)]
    async fn disconnect_completes_only_after_the_tcp_flush() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let flush_polls = Arc::new(AtomicUsize::new(0));
        let close = CancellationToken::new();

        let writer = tokio::spawn(run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(StalledFlushWriter {
                flush_polls: flush_polls.clone(),
            }),
            close.clone(),
            tick_packets(0),
            Arc::new(AtomicUsize::new(0)),
            0,
            Arc::new(AtomicBool::new(false)),
        ));

        let (done_tx, mut done_rx) = oneshot::channel();
        tx.send(OutgoingPacket::flushed(Bytes::from_static(&[1]), done_tx))
            .unwrap();

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(flush_polls.load(Ordering::SeqCst), 1, "flush attempted");
        assert!(
            matches!(done_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "disconnect completion must wait for the stalled TCP flush"
        );

        // Stalled past `DISCONNECT_FLUSH_TIMEOUT`.
        close.cancel();
        writer.abort();
        let _ = writer.await;
        assert!(done_rx.await.is_err(), "failed flush drops the completion");
    }

    /// Busy connection: `try_kick` lands while an earlier flush is stalled.
    /// Disconnect must still go out once the socket drains.
    #[tokio::test(start_paused = true)]
    async fn close_during_stalled_flush_still_sends_the_disconnect() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gate = SocketGate::stalled_flush();
        let close = CancellationToken::new();
        let writer = spawn_gated_writer(rx, writes.clone(), gate.clone(), close.clone());

        tx.send(packet(1)).unwrap();
        tx.send(OutgoingPacket::Flush).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        tx.send(packet(0xDC)).unwrap();
        close.cancel();
        tokio::time::sleep(Duration::from_millis(20)).await;
        gate.open();

        tokio::time::timeout(Duration::from_millis(50), writer)
            .await
            .expect("drain must finish once the socket drains")
            .unwrap();
        assert_eq!(
            writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .last(),
            Some(&0xDC),
            "disconnect written after the stalled flush"
        );
        assert_eq!(gate.flushed.load(Ordering::SeqCst), 1);
    }

    /// Full socket buffer: `try_kick` lands mid-write. Frame finishes whole, then the disconnect.
    #[tokio::test(start_paused = true)]
    async fn close_during_stalled_write_finishes_the_frame() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gate = SocketGate::stalled_write();
        let close = CancellationToken::new();
        let writer = spawn_gated_writer(rx, writes.clone(), gate.clone(), close.clone());

        tx.send(packet(1)).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        tx.send(packet(0xDC)).unwrap();
        close.cancel();
        tokio::time::sleep(Duration::from_millis(20)).await;
        gate.open();

        tokio::time::timeout(Duration::from_millis(50), writer)
            .await
            .expect("drain must finish once the socket drains")
            .unwrap();
        assert_eq!(
            *writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            [1, 1, 1, 0xDC],
            "stalled frame written whole, disconnect behind it"
        );
        assert_eq!(gate.flushed.load(Ordering::SeqCst), 1);
    }

    /// If Peer never reads `close()`, must still end the writer within the disconnect budget
    #[tokio::test(start_paused = true)]
    async fn close_bounds_a_stalled_write() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let close = CancellationToken::new();
        let writer = spawn_gated_writer(rx, writes, SocketGate::stalled_write(), close.clone());

        tx.send(packet(1)).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        close.cancel();

        tokio::time::timeout(DISCONNECT_FLUSH_TIMEOUT + Duration::from_secs(1), writer)
            .await
            .expect("stalled write must give up at DISCONNECT_FLUSH_TIMEOUT")
            .unwrap();
    }

    /// `try_kick`: enqueue mid-tick, `close()` at once. The disconnect must still go out.
    #[tokio::test(start_paused = true)]
    async fn close_writes_and_flushes_the_queued_disconnect() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let suspend = tick_packets(1);
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes.clone(), flushes.clone(), suspend, close.clone());
        tokio::time::sleep(Duration::from_millis(10)).await;

        tx.send(packet(0xDC)).unwrap();
        close.cancel();
        tokio::time::timeout(Duration::from_millis(50), writer)
            .await
            .expect("drain on close must not hang on a healthy socket")
            .unwrap();

        assert_eq!(flushes.load(Ordering::SeqCst), 1, "flushed despite suspend");
        assert_eq!(
            writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .last(),
            Some(&0xDC),
            "disconnect written before the writer stops"
        );
    }

    /// `close()` before the writer ever ran: the queue is still drained.
    #[tokio::test(start_paused = true)]
    async fn close_before_start_still_drains_the_queue() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let close = CancellationToken::new();

        for i in 1..=3 {
            tx.send(packet(i)).unwrap();
        }
        close.cancel();
        run_writer(rx, writes.clone(), flushes.clone(), tick_packets(0), close).await;

        let written = writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let payloads: Vec<u8> = written.chunks(2).map(|frame| frame[1]).collect();
        assert_eq!(payloads, [1, 2, 3], "one [len, id] frame per queued packet");
        assert_eq!(flushes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn send_packet_now_does_not_overtake_queued_tick_packets() {
        const TICK: u8 = 0xAA;
        const NOW: u8 = 0xBB;

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let suspend = tick_packets(1);
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes.clone(), flushes, suspend, close.clone());

        tx.send(packet(TICK)).unwrap();
        let (done_tx, done_rx) = oneshot::channel();
        tx.send(OutgoingPacket::high_priority(
            Bytes::from_static(&[NOW]),
            done_tx,
        ))
        .unwrap();
        tokio::time::timeout(Duration::from_millis(50), done_rx)
            .await
            .expect("send_packet_now must complete")
            .expect("writer dropped");

        let written = writes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let tick_at = written.iter().position(|&b| b == TICK);
        let now_at = written.iter().position(|&b| b == NOW);
        assert!(
            tick_at.is_some() && now_at.is_some() && tick_at < now_at,
            "FIFO: tick packet {TICK:#x} must be written before send_packet_now {NOW:#x}, got {written:?}"
        );

        drop(tx);
        close.cancel();
        writer.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn flush_stops_drain_so_later_packets_are_the_next_tick() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let suspend = tick_packets(1);
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

        tx.send(packet(1)).unwrap();
        tx.send(OutgoingPacket::Flush).unwrap();
        tx.send(packet(2)).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            flushes.load(Ordering::SeqCst),
            1,
            "Flush must not pull the next tick's packets into this TCP flush"
        );

        tx.send(OutgoingPacket::Flush).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(flushes.load(Ordering::SeqCst), 2);

        drop(tx);
        close.cancel();
        writer.await.unwrap();
    }
}
