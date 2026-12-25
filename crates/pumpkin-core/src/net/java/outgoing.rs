//! Tick-thread enqueue is non-blocking; socket write/flush is a dedicated task.
//! Vanilla `suspendFlushing` / `resumeFlushing` write a game tick without flushing,
//! then `Connection.flushChannel` once so `CBlockEvent` and entity motion share a tick.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    Arc,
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

use super::PacketGuard;
use super::chunk_frame::ChunkFrame;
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

// Bundles and chunk batches are mutually exclusive. Keep a single tag in
// every queued packet, including ordinary traffic that has no shared frame.
pub(super) enum PacketGroup {
    Single,
    Bundle { observed: bool },
    Start(Arc<ChunkBatch>),
    Chunk(Option<Arc<ChunkBatch>>, Option<Arc<ChunkFrame>>),
    End(Arc<ChunkBatch>, u16),
}

impl PacketGroup {
    pub(super) fn has_started(&self) -> bool {
        match self {
            Self::Start(batch) | Self::Chunk(Some(batch), _) | Self::End(batch, _) => {
                batch.has_started()
            }
            Self::Single | Self::Bundle { .. } | Self::Chunk(None, _) => true,
        }
    }

    fn prepare(&self, data: &mut Bytes) -> bool {
        match self {
            Self::Single | Self::Bundle { .. } | Self::Start(_) => true,
            Self::Chunk(..) => self.has_started(),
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

pub(super) enum OutgoingPacket {
    Data {
        data: Bytes,
        /// Bytes counted in `pending_bytes` when the packet was queued. Released
        /// once it is written or dropped, whatever size a `Transform` gives it.
        reserved: usize,
        group: PacketGroup,
        transform: Option<Transform>,
        completion: Option<Completion>,
        guard: Option<PacketGuard>,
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
    guard: Option<PacketGuard>,
}

impl FramePacket {
    fn check_guard(&mut self) -> bool {
        let Some(guard) = self.guard.take() else {
            return true;
        };
        if guard.allow() {
            true
        } else {
            guard.reject();
            false
        }
    }

    fn discard_in_place(&mut self, ctx: &WriterCtx) {
        if let Some(guard) = self.guard.take() {
            guard.reject();
        }
        if let PacketGroup::Chunk(Some(ref batch), _) = self.group {
            batch.dropped_chunks.fetch_add(1, Ordering::Relaxed);
        }
        decrement_pending_bytes(&ctx.pending_bytes, self.reserved);
        complete_dropped(self.completion.take());
        self.transform = None;
        self.reserved = 0;
    }

    fn discard(mut self, ctx: &WriterCtx) {
        self.discard_in_place(ctx);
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
            guard: None,
        }
    }

    pub fn high_priority(data: Bytes, completion: oneshot::Sender<bool>) -> Self {
        Self::Data {
            reserved: data.len(),
            group: PacketGroup::Single,
            data,
            transform: None,
            completion: Some(Completion::Framed(completion)),
            guard: None,
        }
    }

    pub fn flushed(data: Bytes, completion: oneshot::Sender<bool>) -> Self {
        Self::Data {
            reserved: data.len(),
            group: PacketGroup::Single,
            data,
            transform: None,
            completion: Some(Completion::Flushed(completion)),
            guard: None,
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

    pub(super) fn with_group(mut self, packet_group: PacketGroup) -> Self {
        if let Self::Data { group, .. } = &mut self {
            *group = packet_group;
        }
        self
    }

    #[must_use]
    pub fn with_guard(mut self, guard: Option<PacketGuard>) -> Self {
        if let Self::Data { guard: slot, .. } = &mut self {
            *slot = guard;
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
                guard,
            } => {
                *flush_request = flush_request.merge(FlushRequest::IfNotSuspended);
                packets.push_back(FramePacket {
                    data,
                    reserved,
                    group,
                    transform,
                    completion,
                    guard,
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
        debug_assert!(packet.completion.is_none());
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
            guard: None,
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
        if !extras.is_empty()
            && let PacketGroup::Chunk(_, frame) = &mut packet.group
        {
            *frame = None;
        }
        if let PacketGroup::Start(batch) = &packet.group {
            batch.started.store(true, Ordering::Relaxed);
        }
        if packet.check_guard() {
            ready.push_back(packet);
        } else {
            packet.discard(ctx);
        }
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
            guard: None,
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
        let next_len = data_len.saturating_add(packet.data.len());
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
    let mut budget = MAX_FRAME_BATCH_DATA_SIZE;
    let mut looked_ahead = false;
    for (i, packet) in batch.iter().enumerate() {
        let result = match &packet.group {
            PacketGroup::Chunk(_, Some(shared)) => {
                // Writers often encounter the same chunks in the same order. Before waiting
                // on a peer, help compress later snapshots once, after all plugin transforms.
                if !looked_ahead
                    && writer.is_compressing_packet(&packet.data)
                    && shared.in_progress(&packet.data)
                {
                    looked_ahead = true;
                    for later in &batch[i + 1..] {
                        if let PacketGroup::Chunk(_, Some(next)) = &later.group
                            && let Err(err) =
                                next.prepare(&mut writer, &later.data, &mut frame, &mut budget)
                        {
                            return (writer, frame, Some(err));
                        }
                    }
                }
                shared.append(&mut writer, &packet.data, &mut frame, &mut budget)
            }
            _ => writer.frame_packet(&packet.data, &mut frame),
        };
        if let Err(err) = result {
            frame_err = Some(err);
            break;
        }
    }
    (writer, frame, frame_err)
}

/// Compressing batches are framed on a blocking task.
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
    let needs_offload = packet_batch
        .iter()
        .any(|packet| writer.is_compressing_packet(&packet.data));

    if needs_offload {
        tokio::task::spawn_blocking(move || {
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
    suspend_flushing: Arc<AtomicBool>,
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
        let suspended = ctx.suspend_flushing.load(Ordering::Acquire);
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
    // Order: close, packets, 50ms fallback.
    tokio::select! {
        biased;
        () = ctx.close_token.cancelled() => WriterStep::Stop,
        res = packet_receiver.recv() => res.map_or(WriterStep::Stop, WriterStep::Packet),
        _ = flush_interval.tick(), if state.unflushed
            && !ctx.suspend_flushing.load(Ordering::Acquire) => WriterStep::Flush,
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
        if let Some(transform) = packet.transform.take() {
            // The writer resolves batch packets in order, even across flush barriers.
            if !packet.group.prepare(&mut packet.data) {
                packet.discard(ctx);
                continue;
            }
            writer = write_ready_frames(writer, &mut ready, state, ctx).await?;
            if !state.on_flush.is_empty() {
                state.flush_pending(&mut writer, ctx).await.ok()?;
            }
            transform_packet(packet, transform, &mut ready, &mut writer, state, ctx).await?;
        } else {
            if !packet.check_guard() {
                packet.discard(ctx);
                continue;
            }
            if !packet.group.prepare(&mut packet.data) {
                packet.discard(ctx);
                continue;
            }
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
    suspend_flushing: Arc<AtomicBool>,
    pending_bytes: Arc<AtomicUsize>,
    id: u64,
    in_transform: Arc<AtomicBool>,
) {
    let ctx = WriterCtx {
        close_token,
        suspend_flushing,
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

        // Flushed above already, so skip the final flush.
        if disconnected {
            return;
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
    packet_receiver.close();
    let mut packets = VecDeque::new();
    // Closing: flushes once below, suspended or not.
    let mut flush_request = FlushRequest::None;
    while let Ok(packet) = packet_receiver.try_recv() {
        packet.ingest(&mut flush_request, &mut packets);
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

    fn packet(n: u8) -> OutgoingPacket {
        OutgoingPacket::normal(Bytes::from(vec![n]))
    }

    async fn run_writer(
        rx: UnboundedReceiver<OutgoingPacket>,
        writes: Arc<std::sync::Mutex<Vec<u8>>>,
        flushes: Arc<AtomicUsize>,
        suspend: Arc<AtomicBool>,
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
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
            0,
            Arc::new(AtomicBool::new(false)),
        ))
    }

    fn spawn_writer(
        rx: UnboundedReceiver<OutgoingPacket>,
        writes: Arc<std::sync::Mutex<Vec<u8>>>,
        flushes: Arc<AtomicUsize>,
        suspend: Arc<AtomicBool>,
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
            Arc::new(AtomicBool::new(false)),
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
                Arc::new(AtomicBool::new(true)),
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
            Arc::new(AtomicBool::new(false)),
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
                    .with_group(PacketGroup::Start(start.clone())),
            )
            .unwrap();
            tx.send(OutgoingPacket::Flush).unwrap();
            tx.send(
                OutgoingPacket::high_priority(Bytes::from_static(&[2]), chunk_tx)
                    .with_transform(Some(transform(Some(&[2]), &[&[6]])))
                    .with_group(PacketGroup::Chunk(Some(start.clone()), None)),
            )
            .unwrap();
            tx.send(
                OutgoingPacket::high_priority(Bytes::from_static(&[3]), end_tx)
                    .with_group(PacketGroup::End(start, 1)),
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
                Arc::new(AtomicBool::new(false)),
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
                    .with_group(PacketGroup::Chunk(Some(batch.clone()), None)),
            )
            .unwrap();
            tx.send(OutgoingPacket::Flush).unwrap();
            tx.send(
                packet(3)
                    .with_transform(Some(transform(keep_second_chunk.then_some(&[3]), &[])))
                    .with_group(PacketGroup::Chunk(Some(batch.clone()), None)),
            )
            .unwrap();
            tx.send(
                OutgoingPacket::normal(end)
                    .with_group(PacketGroup::End(batch, 2))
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
                Arc::new(AtomicBool::new(false)),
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
    async fn transformed_guard_rejection_is_counted_before_batch_end() {
        use pumpkin_data::packet::clientbound::play::CHUNK_BATCH_FINISHED;

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let batch = Arc::new(ChunkBatch::new(true));
        let end = serialize_packet(&CChunkBatchEnd::new(1), &CURRENT_MC_VERSION).unwrap();
        let pending = Arc::new(AtomicUsize::new(1 + end.len()));
        let checks = Arc::new(AtomicUsize::new(0));
        let guard_checks = checks.clone();
        let end_id = CHUNK_BATCH_FINISHED.0 as u8;

        tx.send(
            packet(1)
                .with_transform(Some(transform(Some(&[1]), &[])))
                .with_group(PacketGroup::Chunk(Some(batch.clone()), None))
                .with_guard(Some(PacketGuard::shared(
                    Arc::new(move || {
                        guard_checks.fetch_add(1, Ordering::Relaxed);
                        false
                    }),
                    None,
                ))),
        )
        .unwrap();
        tx.send(OutgoingPacket::normal(end).with_group(PacketGroup::End(batch, 1)))
            .unwrap();
        drop(tx);

        run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::new(AtomicUsize::new(0)),
            }),
            CancellationToken::new(),
            Arc::new(AtomicBool::new(false)),
            pending.clone(),
            0,
            Arc::new(AtomicBool::new(false)),
        )
        .await;

        assert_eq!(*writes.lock().unwrap(), vec![2, end_id, 0]);
        assert_eq!(pending.load(Ordering::SeqCst), 0);
        assert_eq!(checks.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn shared_chunk_frames_keep_plugin_results_and_batch_counts_local()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::net::java::chunk_frame::ChunkFrameSlot;

        const ORIGINAL: &[u8] = &[1; 256];
        const REPLACEMENT: &[u8] = &[2; 256];
        const EXTRA: &[u8] = &[9];
        let compression = (32, 1);
        let data = Bytes::from_static(ORIGINAL);
        let slot = ChunkFrameSlot::default();
        let _peer = slot.subscribe(&data);
        let (observed, observation) = oneshot::channel();
        let observe: Transform = Box::new(move |packet| {
            Box::pin(async move {
                let _ = observed.send(packet.clone());
                Transformed {
                    packet: Some(packet),
                    extras: Vec::new(),
                }
            })
        });

        // Warm the cache before running the handlers, then check a clean reader again.
        for (handler, payload, count) in [
            (None, ORIGINAL, 1),
            (Some(observe), ORIGINAL, 1),
            (Some(transform(Some(REPLACEMENT), &[])), REPLACEMENT, 1),
            (Some(transform(None, &[EXTRA])), EXTRA, 0),
            (None, ORIGINAL, 1),
        ] {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let batch = Arc::new(ChunkBatch::new(true));
            let chunk = PacketGroup::Chunk(Some(batch.clone()), Some(slot.subscribe(&data)));
            let end = serialize_packet(&CChunkBatchEnd::new(1), &CURRENT_MC_VERSION)?;
            // Keep one unrelated byte reserved to catch double releases as well as leaks.
            let pending = Arc::new(AtomicUsize::new(1 + data.len() + end.len()));
            tx.send(
                OutgoingPacket::normal(data.clone())
                    .with_transform(handler)
                    .with_group(chunk),
            )?;
            tx.send(OutgoingPacket::normal(end).with_group(PacketGroup::End(batch, 1)))?;
            drop(tx);

            let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut writer = TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::default(),
            });
            writer.set_compression(compression);
            run_outgoing_packet_writer(
                rx,
                writer,
                CancellationToken::new(),
                Arc::default(),
                pending.clone(),
                0,
                Arc::default(),
            )
            .await;

            let mut direct = TCPNetworkEncoder::new(tokio::io::sink());
            direct.set_compression(compression);
            let mut expected = Vec::new();
            direct.frame_packet(&Bytes::from_static(payload), &mut expected)?;
            let end = serialize_packet(&CChunkBatchEnd::new(count), &CURRENT_MC_VERSION)?;
            direct.frame_packet(&end, &mut expected)?;
            assert_eq!(*writes.lock().map_err(|_| "writer poisoned")?, expected);
            assert_eq!(pending.load(Ordering::SeqCst), 1);
        }
        assert_eq!(observation.await?, data);
        Ok(())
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
            Arc::new(AtomicBool::new(false)),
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
            guard: None,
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
            Arc::new(AtomicBool::new(false)),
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
            Arc::new(AtomicBool::new(false)),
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
            Arc::new(AtomicBool::new(false)),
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
            Arc::new(AtomicBool::new(false)),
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
            Arc::new(AtomicBool::new(false)),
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
            Arc::new(AtomicBool::new(false)),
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
        let suspend = Arc::new(AtomicBool::new(false));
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
        let suspend = Arc::new(AtomicBool::new(false));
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
        let suspend = Arc::new(AtomicBool::new(true));
        let close = CancellationToken::new();

        let writer = spawn_writer(rx, writes, flushes.clone(), suspend.clone(), close.clone());

        tx.send(packet(1)).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            flushes.load(Ordering::SeqCst),
            0,
            "mid-tick 50ms timer must not flush while suspendFlushing is set"
        );

        suspend.store(false, Ordering::Release);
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
        let suspend = Arc::new(AtomicBool::new(true));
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
            Arc::new(AtomicBool::new(false)),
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
            Arc::new(AtomicBool::new(false)),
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
        let suspend = Arc::new(AtomicBool::new(true));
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
        run_writer(
            rx,
            writes.clone(),
            flushes.clone(),
            Arc::new(AtomicBool::new(false)),
            close,
        )
        .await;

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
        let suspend = Arc::new(AtomicBool::new(true));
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
        let suspend = Arc::new(AtomicBool::new(true));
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
