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

use super::JavaClient;
use bytes::Bytes;

mod batch;
mod compression;
pub(super) use batch::TickPackets;
pub use batch::{BatchRecipients, PacketBatch, SharedRecipients};
pub(in crate::net) use compression::ChunkFrame;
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
    mpsc::{Receiver, error::TryRecvError},
    oneshot,
};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::net::{MAX_PENDING_BYTES, decrement_pending_bytes, try_reserve};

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

    fn should_flush(self, suspended: bool, tick: &TickPackets) -> bool {
        match self {
            Self::Always => true,
            // A region may still be adding packets after the server tick ends.
            Self::IfNotSuspended if !suspended => tick.should_flush(),
            Self::IfNotSuspended | Self::None => false,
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
    Chunk(Arc<ChunkFrame>),
    Framed,
    Batch { bytes: Vec<u8>, tick_end: bool },
    Single,
    Bundle { observed: bool },
}

// Small movement packets can share a single writer wakeup.
const MAX_BATCH_BYTES: usize = 16 * 1024;
const MAX_BATCH_PACKETS: usize = 2048;
const MAX_BATCH_PACKET_LEN: usize = 126;
const SHORT_HEADER: usize = 2;

// At 1,000 players, each viewer can queue 999 body rotations, 999 head rotations
// and one flush per tick. Eight ticks need 15,992 commands.
pub(super) const MAX_PENDING_COMMANDS: usize = 16_384;

// Below the compression threshold, the data length is zero. The packet size
// limit keeps both length fields to one byte each.
fn append_short_frame(out: &mut Vec<u8>, packet: &[u8]) {
    debug_assert!(packet.len() <= MAX_BATCH_PACKET_LEN);
    out.extend_from_slice(&[packet.len() as u8 + 1, 0]);
    out.extend_from_slice(packet);
}

#[derive(Default)]
pub(super) struct PacketBuffer {
    pub(super) holds: usize,
    writer_busy: bool,
    flush_on_release: bool,
    // Packets written while flushing was suspended still need a flush barrier.
    needs_barrier: bool,
    packets: Vec<u8>,
    count: usize,
}

impl PacketBuffer {
    fn can_batch(&self, client: &super::JavaClient) -> bool {
        self.writer_busy
            || self.holds != 0
            || client.tick_packets.flush_holds.load(Ordering::Acquire) != 0
    }

    fn push(&mut self, client: &JavaClient, data: &[u8], head: Option<&Bytes>) -> bool {
        let count = 1 + usize::from(head.is_some());
        self.make_space(
            client,
            count,
            SHORT_HEADER * count + data.len() + head.map_or(0, Bytes::len),
        );
        let queue = &client.outgoing_packet_queue_send;
        if client.tick_packets.closing.load(Ordering::Acquire)
            || queue.is_closed()
            || queue.capacity() == 0
        {
            client.reject_outgoing(None);
            self.submit(client, false);
            return false;
        }
        self.count += count;
        for packet in std::iter::once(data).chain(head.map(Bytes::as_ref)) {
            append_short_frame(&mut self.packets, packet);
        }
        true
    }

    const fn full(&self, count: usize, bytes: usize) -> bool {
        self.count + count > MAX_BATCH_PACKETS || self.packets.len() + bytes > MAX_BATCH_BYTES
    }

    fn make_space(&mut self, client: &JavaClient, count: usize, bytes: usize) {
        if self.full(count, bytes) {
            let size = self.packets.len();
            if self.submit(client, false) {
                self.packets.reserve(size);
            }
        }
    }

    fn take(&mut self, tick_end: bool) -> Option<OutgoingPacket> {
        if self.count == 0 {
            return None;
        }
        let packets = std::mem::take(&mut self.packets);
        let reserved = packets.len() - SHORT_HEADER * std::mem::take(&mut self.count);
        Some(OutgoingPacket::Data {
            data: Bytes::new(),
            reserved,
            group: PacketGroup::Batch {
                bytes: packets,
                tick_end,
            },
            transform: None,
            completion: None,
            chunk_batch: None,
        })
    }

    // The caller must drop rejected packets after unlocking because callbacks can reenter.
    fn try_post(&mut self, client: &JavaClient, packet: OutgoingPacket) -> Option<OutgoingPacket> {
        if client.tick_packets.closing.load(Ordering::Acquire) {
            return Some(packet);
        }
        let Ok(slot) = client.outgoing_packet_queue_send.try_reserve() else {
            client.reject_outgoing(None);
            return Some(packet);
        };
        self.needs_barrier = !packet.is_barrier();
        if !self.needs_barrier {
            // The writer can consume the barrier as soon as the permit sends it.
            client.tick_packets.barriers.fetch_add(1, Ordering::Release);
            self.flush_on_release = false;
        }
        self.writer_busy = true;
        slot.send(packet);
        None
    }

    fn submit(&mut self, client: &JavaClient, tick_end: bool) -> bool {
        if let Some(batch) = self.take(tick_end)
            && let Some(OutgoingPacket::Data { reserved, .. }) = self.try_post(client, batch)
        {
            decrement_pending_bytes(&client.pending_bytes, reserved);
            return false;
        }
        true
    }
}

impl super::JavaClient {
    pub(super) fn finish_packet_tick(&self) {
        self.tick_packets.with_buffer(|buffer| {
            if buffer.count != 0 {
                buffer.submit(self, true);
            } else if buffer.needs_barrier {
                let _ = buffer.try_post(self, OutgoingPacket::Flush);
            }
        });
    }

    pub(super) fn finish_packet_batch(&self) {
        self.tick_packets.finish(|buffer| {
            if self.tick_packets.flush_holds.load(Ordering::Acquire) != 0 {
                return;
            }
            // An empty batch can still have earlier packets waiting to flush.
            if std::mem::take(&mut buffer.flush_on_release) && buffer.count == 0 {
                let _ = buffer.try_post(self, OutgoingPacket::Flush);
            } else {
                buffer.submit(self, false);
            }
        });
    }

    /// Queues movement and its optional head rotation together when both fit in a batch.
    pub(crate) fn enqueue_unobserved_update(&self, body: &Bytes, head: Option<&Bytes>) {
        if self.is_closed() {
            return;
        }
        if body.len() > MAX_BATCH_PACKET_LEN || head.is_some_and(|h| h.len() > MAX_BATCH_PACKET_LEN)
        {
            self.try_enqueue_packet_data_unobserved(body.clone());
            if let Some(head) = head {
                self.try_enqueue_packet_data_unobserved(head.clone());
            }
            return;
        }
        let len = body.len() + head.map_or(0, Bytes::len);
        if self.reserve_bytes(len).is_none() {
            return;
        }
        let open = self.tick_packets.with_buffer(|buffer| {
            if !buffer.push(self, body, head) {
                return false;
            }
            if !buffer.can_batch(self) {
                buffer.submit(self, false);
            }
            true
        });
        if !open {
            decrement_pending_bytes(&self.pending_bytes, len);
        }
    }

    /// Keep a single FIFO across region workers, the tick barrier and disconnects.
    pub(super) fn send_ordered(&self, packet: OutgoingPacket, batch: bool) -> bool {
        self.send_ordered_if(packet, batch, || true)
    }

    // Under the queue lock, reject stale chunks that could undo newer block updates.
    pub(super) fn send_ordered_if(
        &self,
        packet: OutgoingPacket,
        batch: bool,
        current: impl FnOnce() -> bool,
    ) -> bool {
        // Dropping a transform or signaling a rejected write can reenter this connection.
        let mut pending = Some(packet);
        let accepted = self.tick_packets.with_buffer(|buffer| {
            if !current() {
                return false;
            }
            if batch
                && let Some(OutgoingPacket::Data {
                    data,
                    group: PacketGroup::Single,
                    transform: None,
                    completion: None,
                    chunk_batch: None,
                    ..
                }) = &pending
                && data.len() <= MAX_BATCH_PACKET_LEN
                && buffer.can_batch(self)
            {
                return buffer.push(self, data, None);
            }
            if !buffer.submit(self, false) {
                return false;
            }
            pending = pending
                .take()
                .and_then(|command| buffer.try_post(self, command));
            pending.is_none()
        });
        if !accepted
            && let Some(OutgoingPacket::Data {
                reserved,
                completion,
                ..
            }) = pending
        {
            decrement_pending_bytes(&self.pending_bytes, reserved);
            complete_dropped(completion);
        }
        accepted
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
    fn payloads(&self) -> impl Iterator<Item = &[u8]> {
        let (single, mut batch) = match &self.group {
            PacketGroup::Batch { bytes, .. } => (None, bytes.as_slice()),
            _ => (Some(self.data.as_ref()), &[][..]),
        };
        single.into_iter().chain(std::iter::from_fn(move || {
            let (&len, rest) = batch.split_first()?;
            let (packet, remaining) = rest.split_at(usize::from(len));
            batch = remaining;
            Some(&packet[1..])
        }))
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

    const fn is_barrier(&self) -> bool {
        matches!(
            self,
            Self::Flush
                | Self::Data {
                    group: PacketGroup::Batch { tick_end: true, .. },
                    ..
                }
        )
    }

    fn ingest(self, flush_request: &mut FlushRequest, packets: &mut VecDeque<FramePacket>) {
        let request = if self.is_barrier() {
            FlushRequest::Always
        } else {
            FlushRequest::IfNotSuspended
        };
        *flush_request = flush_request.merge(request);
        if let Self::Data {
            data,
            reserved,
            group,
            transform,
            completion,
            chunk_batch,
        } = self
        {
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
        () = async {
            tokio::time::sleep_until(state.last_tcp_flush + TICK_FLUSH_INTERVAL).await;
            // A new tick can suspend flushing before the previous barrier runs.
            while ctx.tick_packets.flush_holds.load(Ordering::Acquire) != 0
                && ctx.tick_packets.barriers.load(Ordering::Acquire) == 0 {
                tokio::time::sleep(TICK_FLUSH_INTERVAL).await;
            }
        }, if state.unflushed => {
            // The observer may need a client reply to an earlier packet before it can return.
            state.flush_pending(writer, ctx).await.ok()?;
            transformed.await
        }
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
    let Err(new_bytes) = try_reserve(pending_bytes, len) else {
        return Some(len);
    };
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
            PacketGroup::Batch { .. } => packet.reserved,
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

fn packed_frames_ready<W: AsyncWrite + Unpin>(writer: &TCPNetworkEncoder<W>) -> bool {
    writer
        .compression_threshold()
        .is_some_and(|min| min > MAX_BATCH_PACKET_LEN)
}

fn frame_packet_batch<W: AsyncWrite + Unpin>(
    mut writer: TCPNetworkEncoder<W>,
    batch: &mut [FramePacket],
) -> (TCPNetworkEncoder<W>, Vec<u8>, Option<PacketEncodeError>) {
    // The writer owns these bytes, so it can encrypt them in place.
    let ready = packed_frames_ready(&writer);
    if ready
        && let [one] = batch
        && let PacketGroup::Batch { bytes, .. } = &mut one.group
    {
        return (writer, std::mem::take(bytes), None);
    }
    let capacity = batch
        .iter()
        .map(|packet| match &packet.group {
            PacketGroup::Batch { bytes: packed, .. } => packed.len(),
            PacketGroup::Framed => packet.data.len(),
            _ if writer.is_compressing_packet(&packet.data) => 0,
            _ => packet.data.len() + 6,
        })
        .sum();
    let mut frame = Vec::with_capacity(capacity);
    let mut frame_err = None;
    'packets: for packet in batch {
        if ready && let PacketGroup::Batch { bytes: packed, .. } = &packet.group {
            frame.extend_from_slice(packed);
            continue;
        }
        if matches!(packet.group, PacketGroup::Framed) {
            frame.extend_from_slice(&packet.data);
            continue;
        }
        for data in packet.payloads() {
            if let Err(err) = writer.frame_packet(data, &mut frame) {
                frame_err = Some(err);
                break 'packets;
            }
        }
    }
    (writer, frame, frame_err)
}

// Smaller batches take less time to compress inline than to dispatch to another worker.
const COMPRESS_OFFLOAD_MIN_BYTES: usize = 4 * 1024;

async fn frame_batch_maybe_offload<W: AsyncWrite + Unpin + Send + 'static>(
    writer: TCPNetworkEncoder<W>,
    mut packet_batch: Vec<FramePacket>,
) -> Result<
    (
        TCPNetworkEncoder<W>,
        Vec<FramePacket>,
        Vec<u8>,
        Option<PacketEncodeError>,
    ),
    String,
> {
    let mut compressing_bytes = 0;
    for packet in &mut packet_batch {
        if let PacketGroup::Chunk(shared) = &packet.group
            && packet.data.len() >= COMPRESS_OFFLOAD_MIN_BYTES
            && let Some(level) = writer.compression_level_for(&packet.data)
            && let Some(frame) = shared.prepare(&packet.data, level).await?
        {
            packet.group = PacketGroup::Framed;
            packet.data = frame;
            continue;
        }
        if compressing_bytes >= COMPRESS_OFFLOAD_MIN_BYTES
            || writer.compression_threshold().is_none_or(|min| {
                min > MAX_BATCH_PACKET_LEN && matches!(packet.group, PacketGroup::Batch { .. })
            })
        {
            continue;
        }
        for data in packet.payloads() {
            if writer.is_compressing_packet(data) {
                compressing_bytes += data.len();
                if compressing_bytes >= COMPRESS_OFFLOAD_MIN_BYTES {
                    break;
                }
            }
        }
    }

    if compressing_bytes >= COMPRESS_OFFLOAD_MIN_BYTES {
        let permit = compression::slot().await?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let (writer, frame, frame_err) = frame_packet_batch(writer, &mut packet_batch);
            (writer, packet_batch, frame, frame_err)
        })
        .await
        .map_err(|err| err.to_string())
    } else {
        let (writer, frame, frame_err) = frame_packet_batch(writer, &mut packet_batch);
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
            || disconnected
            || fallback_due
            || flush_request.should_flush(suspended, &ctx.tick_packets)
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
    packet_receiver: &mut Receiver<OutgoingPacket>,
    flush_interval: &mut tokio::time::Interval,
    state: &FlushState,
    ctx: &WriterCtx,
) -> WriterStep {
    // An idle viewer can receive a whole region's updates between ticks.
    // Check the tail under the send lock so the next producer either joins
    // this write or wakes the receiver. Earlier barriers always go first.
    if packet_receiver.is_empty()
        && let Some(batch) = ctx.tick_packets.local_tail(|buffer| {
            if packet_receiver.is_empty() {
                if buffer.holds == 0
                    && ctx.tick_packets.flush_holds.load(Ordering::Acquire) == 0
                    && !ctx.close_token.is_cancelled()
                    && let Some(batch) = buffer.take(false)
                {
                    // Taking the tail directly skips the barrier check in `try_post`.
                    buffer.needs_barrier = true;
                    return Some(batch);
                }
                buffer.writer_busy = false;
            }
            None
        })
    {
        return WriterStep::Packet(batch);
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

/// A writer must yield to other connections even if its socket never blocks.
const WRITER_QUANTUM_BYTES: usize = 64 * 1024;
const WRITER_QUANTUM_MESSAGES: usize = 256;

struct WriterBatch {
    flush: FlushRequest,
    packets: VecDeque<FramePacket>,
    disconnected: bool,
    exhausted: bool,
}

fn drain_until_barrier(
    first: OutgoingPacket,
    packet_receiver: &mut Receiver<OutgoingPacket>,
    closing: bool,
) -> WriterBatch {
    let mut turn = WriterBatch {
        flush: FlushRequest::None,
        packets: VecDeque::new(),
        disconnected: false,
        exhausted: false,
    };
    let mut packet = first;
    let mut bytes = 0;
    for count in 1..=WRITER_QUANTUM_MESSAGES {
        if let OutgoingPacket::Data { reserved, .. } = &packet {
            bytes += *reserved;
        }
        packet.ingest(&mut turn.flush, &mut turn.packets);
        // Check the budget before the flush so a full batch at tick end still yields.
        if count == WRITER_QUANTUM_MESSAGES || bytes >= WRITER_QUANTUM_BYTES {
            turn.exhausted = true;
            break;
        }
        if !closing && turn.flush == FlushRequest::Always {
            break;
        }
        match packet_receiver.try_recv() {
            Ok(next) => packet = next,
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                turn.disconnected = true;
                break;
            }
        }
    }
    turn
}

async fn write_queued_frames<W: AsyncWrite + Unpin + Send + 'static>(
    mut writer: TCPNetworkEncoder<W>,
    mut packets: VecDeque<FramePacket>,
    state: &mut FlushState,
    ctx: &WriterCtx,
) -> Option<TCPNetworkEncoder<W>> {
    // A packed batch already has its frame headers. Only encryption and the write remain.
    if packets.len() == 1
        && let Some(FramePacket {
            group: PacketGroup::Batch { bytes, .. },
            reserved,
            transform: None,
            completion: None,
            chunk_batch: None,
            ..
        }) = packets.front_mut()
        && packed_frames_ready(&writer)
    {
        write_frame(&mut writer, bytes, *reserved, state, ctx).await?;
        return Some(writer);
    }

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

async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut TCPNetworkEncoder<W>,
    bytes: &mut [u8],
    reserved: usize,
    state: &mut FlushState,
    ctx: &WriterCtx,
) -> Option<()> {
    if let Err(err) = writer.write_frame(bytes).await {
        if !ctx.close_token.is_cancelled() {
            warn!("Failed to send packet batch to client {}: {err}", ctx.id);
        }
        return None;
    }
    decrement_pending_bytes(&ctx.pending_bytes, reserved);
    state.unflushed = true;
    Some(())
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

        let written_bytes = returned_batch.iter().map(|packet| packet.reserved).sum();
        write_frame(&mut writer, &mut frame, written_bytes, state, ctx).await?;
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
    mut packet_receiver: Receiver<OutgoingPacket>,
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

        let turn = drain_until_barrier(first, &mut packet_receiver, false);
        if !turn.packets.is_empty() {
            match write_or_close(writer, turn.packets, &mut state, &ctx).await {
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

        if turn.flush == FlushRequest::Always {
            let _ =
                ctx.tick_packets
                    .barriers
                    .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| n.checked_sub(1));
        }
        if state.should_flush_now(turn.flush, turn.disconnected, &ctx) {
            flush_or_exit!(state, writer, &ctx);
        }

        if turn.disconnected {
            break;
        }
        if turn.exhausted {
            tokio::task::yield_now().await;
        }
    }

    let deadline = Instant::now() + DISCONNECT_FLUSH_TIMEOUT;
    drain_on_close(packet_receiver, writer, state, &ctx, deadline).await;
}

/// close only after the disconnect is sent. `try_kick` enqueues it and
/// closes at once, so frame and flush what was admitted before `close()`.
/// A write or flush stalled at close time resumes here. Socket errors return before this.
async fn drain_on_close<W: AsyncWrite + Unpin + Send + 'static>(
    mut packet_receiver: Receiver<OutgoingPacket>,
    mut writer: TCPNetworkEncoder<W>,
    mut state: FlushState,
    ctx: &WriterCtx,
    deadline: Instant,
) {
    let tail = ctx.tick_packets.with_buffer(|buffer| {
        packet_receiver.close();
        buffer.take(false)
    });
    // The partial batch follows all queued packets and shares their shutdown deadline.
    let _ = tokio::time::timeout_at(deadline, async move {
        while let Ok(first) = packet_receiver.try_recv() {
            let turn = drain_until_barrier(first, &mut packet_receiver, true);
            writer = write_queued_frames(writer, turn.packets, &mut state, ctx).await?;
            if turn.exhausted {
                tokio::task::yield_now().await;
            }
        }
        if let Some(tail) = tail {
            let mut packets = VecDeque::new();
            let mut flush = FlushRequest::None;
            tail.ingest(&mut flush, &mut packets);
            writer = write_queued_frames(writer, packets, &mut state, ctx).await?;
        }
        state.flush_pending(&mut writer, ctx).await.ok()
    })
    .await;
}

#[cfg(test)]
mod tests;
