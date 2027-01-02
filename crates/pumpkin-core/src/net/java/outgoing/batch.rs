//! Connections share consecutive updates until a private send, a gap in visibility or a flush.

mod stream;
pub use stream::SharedRecipients;

use super::{
    JavaClient, MAX_BATCH_BYTES, MAX_BATCH_PACKET_LEN, PacketBuffer, SHORT_HEADER,
    append_short_frame,
};
use crate::net::ClientPlatform;
use bytes::Bytes;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use std::ops::Range;
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, Weak,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::{
    pin::Pin,
    task::{Context, Wake, Waker},
};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

const MIN_GROUP_SIZE: usize = 16;

fn key(client: &Arc<ClientPlatform>) -> usize {
    Arc::as_ptr(client).addr()
}

struct BatchSlot {
    member: stream::BatchMember,
    buffer: PacketBuffer,
    tail: Range<usize>,
}

impl BatchSlot {
    fn commit(&mut self, packets: &[u8]) -> &mut PacketBuffer {
        if !self.tail.is_empty() {
            self.buffer
                .packets
                .extend_from_slice(&packets[std::mem::take(&mut self.tail)]);
        }
        &mut self.buffer
    }
}

#[derive(Default)]
struct BatchData {
    slots: Vec<BatchSlot>,
    previous: Weak<stream::BatchMembers>,
    roster: Option<Arc<stream::BatchMembers>>,
    stream: Option<stream::PacketStream>,
    individual: bool,
    short_streams: u8,
    packets: Vec<u8>,
}

impl BatchData {
    fn buffer(&mut self, index: usize) -> &mut PacketBuffer {
        self.separate(index);
        self.slots[index].commit(&self.packets)
    }

    fn record(&mut self, body: &Bytes, head: Option<&Bytes>) -> Range<usize> {
        self.finish_stream();
        let size = SHORT_HEADER + body.len() + head.map_or(0, |h| SHORT_HEADER + h.len());
        if self.packets.len() + size > MAX_BATCH_BYTES {
            for slot in &mut self.slots {
                slot.commit(&self.packets);
            }
            self.packets.clear();
        }
        let start = self.packets.len();
        for packet in std::iter::once(body).chain(head) {
            append_short_frame(&mut self.packets, packet);
        }
        start..self.packets.len()
    }
}

type SharedBatch = Arc<Mutex<BatchData>>;

enum BatchQueue {
    Local(PacketBuffer, Weak<stream::BatchMembers>),
    Group { group: SharedBatch, slot: usize },
}

impl Default for BatchQueue {
    fn default() -> Self {
        Self::Local(PacketBuffer::default(), Weak::new())
    }
}

#[derive(Default)]
struct CloseFlag {
    closed: AtomicBool,
    stream: Mutex<std::sync::Weak<AtomicBool>>,
}

impl CloseFlag {
    fn invalidate(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(stream) = self
            .stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()
        {
            stream.store(true, Ordering::Release);
        }
    }
}

impl Wake for CloseFlag {
    fn wake(self: Arc<Self>) {
        self.invalidate();
    }
}

// Register once per connection to avoid locking the cancellation token for each actor.
struct CloseWatch {
    flag: Arc<CloseFlag>,
    _registration: Pin<Box<WaitForCancellationFutureOwned>>,
}

impl CloseWatch {
    fn new(token: &CancellationToken) -> Self {
        let flag = Arc::new(CloseFlag::default());
        let waker = Waker::from(flag.clone());
        let mut registration = Box::pin(token.clone().cancelled_owned());
        if registration
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_ready()
        {
            flag.invalidate();
        }
        Self {
            flag,
            _registration: registration,
        }
    }
}

#[derive(Default)]
pub(in crate::net::java) struct TickPackets {
    pub(in crate::net::java) flush_holds: AtomicUsize,
    pub(super) barriers: AtomicUsize,
    queue: Mutex<BatchQueue>,
    grouped: AtomicBool,
    pub(in crate::net::java) closing: AtomicBool,
    close: Option<CloseWatch>,
}

impl TickPackets {
    pub(in crate::net::java) fn new(token: &CancellationToken) -> Self {
        Self {
            close: Some(CloseWatch::new(token)),
            ..Self::default()
        }
    }

    fn is_closed(&self, token: &CancellationToken) -> bool {
        self.closing.load(Ordering::Acquire)
            || self
                .close
                .as_ref()
                .is_none_or(|watch| watch.flag.closed.load(Ordering::Acquire))
                && token.is_cancelled()
    }

    pub(in crate::net::java) fn invalidate_stream(&self) {
        if let Some(watch) = &self.close {
            watch.flag.invalidate();
        }
    }

    fn group(&self) -> Option<SharedBatch> {
        if !self.grouped.load(Ordering::Acquire) {
            return None;
        }
        match &*self.lock() {
            BatchQueue::Local(..) => None,
            BatchQueue::Group { group, .. } => Some(group.clone()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, BatchQueue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // Always lock the connection before the group. Broadcasts already holding the
    // group lock must defer individual sends.
    pub(super) fn with_buffer<T>(&self, f: impl FnOnce(&mut PacketBuffer) -> T) -> T {
        match &mut *self.lock() {
            BatchQueue::Local(buffer, _) => f(buffer),
            BatchQueue::Group { group, slot } => {
                let mut frame = group.lock().unwrap_or_else(PoisonError::into_inner);
                f(frame.buffer(*slot))
            }
        }
    }

    pub(super) fn should_flush(&self) -> bool {
        const fn ready(buffer: &mut PacketBuffer) -> bool {
            buffer.flush_on_release = buffer.holds != 0;
            !buffer.flush_on_release
        }
        match &mut *self.lock() {
            BatchQueue::Local(buffer, _) => ready(buffer),
            BatchQueue::Group { group, slot } => {
                let mut frame = group.lock().unwrap_or_else(PoisonError::into_inner);
                ready(&mut frame.slots[*slot].buffer)
            }
        }
    }

    // The group owns the tail until release, so an idle writer can skip the group lock.
    pub(super) fn local_tail<T>(
        &self,
        take: impl FnOnce(&mut PacketBuffer) -> Option<T>,
    ) -> Option<T> {
        match &mut *self.lock() {
            BatchQueue::Local(buffer, _) => take(buffer),
            BatchQueue::Group { .. } => None,
        }
    }

    fn begin(&self, group: Option<&SharedBatch>, id: uuid::Uuid, client: &Arc<ClientPlatform>) {
        let mut queue = self.lock();
        match &mut *queue {
            BatchQueue::Local(buffer, previous) => {
                buffer.holds += 1;
                if let Some(group) = group {
                    let mut frame = group.lock().unwrap_or_else(PoisonError::into_inner);
                    frame.finish_stream();
                    let slot = frame.slots.len();
                    // Slot zero is stable regardless of which actor moves first.
                    if slot == 0 {
                        frame.previous = std::mem::take(previous);
                    }
                    frame.roster = None;
                    frame.slots.push(BatchSlot {
                        member: stream::BatchMember {
                            id,
                            client: Arc::downgrade(client),
                        },
                        buffer: std::mem::take(buffer),
                        tail: 0..0,
                    });
                    *queue = BatchQueue::Group {
                        group: group.clone(),
                        slot,
                    };
                    self.grouped.store(true, Ordering::Release);
                }
            }
            BatchQueue::Group { group, slot } => {
                let mut frame = group.lock().unwrap_or_else(PoisonError::into_inner);
                frame.slots[*slot].buffer.holds += 1;
            }
        }
    }

    pub(super) fn finish(&self, release: impl FnOnce(&mut PacketBuffer)) {
        let mut queue = self.lock();
        if let BatchQueue::Group { group, slot } = &*queue {
            let mut frame = group.lock().unwrap_or_else(PoisonError::into_inner);
            let buffer = frame.buffer(*slot);
            if buffer.holds > 1 {
                buffer.holds -= 1;
                return;
            }
            let mut buffer = std::mem::take(buffer);
            let previous = if *slot == 0 {
                frame
                    .roster
                    .as_ref()
                    .map_or_else(|| frame.previous.clone(), Arc::downgrade)
            } else {
                Weak::new()
            };
            drop(frame);
            // The writer may have drained the last full batch before release.
            buffer.writer_busy = false;
            *queue = BatchQueue::Local(buffer, previous);
            self.grouped.store(false, Ordering::Release);
        }
        if let BatchQueue::Local(buffer, _) = &mut *queue {
            buffer.holds -= 1;
            if buffer.holds == 0 {
                release(buffer);
            }
        }
    }
}

pub struct PacketBatch(Vec<Arc<ClientPlatform>>);

impl PacketBatch {
    /// Queues a broadcast with movement updates where possible. Returns `false`
    /// if the caller needs to send the entire broadcast individually.
    pub(crate) fn send_filtered(clients: &[&Arc<ClientPlatform>], data: &Bytes) -> bool {
        if clients.len() < MIN_GROUP_SIZE || data.len() > MAX_BATCH_PACKET_LEN {
            return false;
        }
        let Some(group) = clients
            .iter()
            .find_map(|client| client.java()?.tick_packets.group())
        else {
            return false;
        };
        let Some(others) = group
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send_filtered(clients, data)
        else {
            return false;
        };
        for client in others {
            client.try_enqueue_packet(data.clone());
        }
        true
    }

    pub(crate) const MIN_GROUP: usize = MIN_GROUP_SIZE;

    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    /// Shared batches require clients sorted by connection address to match the viewer list.
    pub(crate) fn include<'a>(
        &mut self,
        clients: impl Iterator<Item = (uuid::Uuid, &'a Arc<ClientPlatform>)>,
        shared: bool,
    ) {
        let group = shared.then(|| {
            Arc::new(Mutex::new(BatchData {
                slots: Vec::with_capacity(clients.size_hint().0),
                ..BatchData::default()
            }))
        });
        for (id, client) in clients {
            if let Some(java) = client.java() {
                java.tick_packets.begin(group.as_ref(), id, client);
                self.0.push(client.clone());
            }
        }
    }
}

impl Drop for PacketBatch {
    fn drop(&mut self) {
        for client in &self.0 {
            if let Some(java) = client.java() {
                java.finish_packet_batch();
            }
        }
    }
}

/// Keeps pairings in batch order so each viewer can resume from its own position.
pub struct BatchRecipients<T>(Vec<Arc<T>>);

impl<T: AsRef<Arc<ClientPlatform>>> BatchRecipients<T> {
    pub(crate) fn cached<'a, 'b>(
        cached: &'a std::sync::OnceLock<Option<Self>>,
        viewers: impl ExactSizeIterator<Item = &'b Arc<T>> + Clone,
    ) -> Option<&'a Self>
    where
        T: 'b,
    {
        if let Some(cached) = cached.get() {
            return cached.as_ref();
        }
        // A missing batch is temporary. Caching that miss would skip later batches.
        if viewers.len() < MIN_GROUP_SIZE
            || !viewers.clone().any(|viewer| {
                viewer
                    .as_ref()
                    .as_ref()
                    .java()
                    .is_some_and(|java| java.tick_packets.grouped.load(Ordering::Acquire))
            })
        {
            return None;
        }
        cached.get_or_init(|| Self::new(viewers)).as_ref()
    }

    fn new<'a>(viewers: impl Iterator<Item = &'a Arc<T>>) -> Option<Self>
    where
        T: 'a,
    {
        let mut clients: Vec<_> = viewers
            .filter(|v| v.as_ref().as_ref().java().is_some())
            .cloned()
            .collect();
        if clients.len() < MIN_GROUP_SIZE {
            return None;
        }
        clients.sort_unstable_by_key(|v| key(v.as_ref().as_ref()));
        Some(Self(clients))
    }

    /// Returns the viewers that need individual sends after the group lock is released.
    pub(crate) fn send(
        &self,
        body: &Bytes,
        head: Option<&Bytes>,
        limit: usize,
        ready: impl Fn(&T) -> bool,
    ) -> Option<Vec<&T>> {
        if body.len() > MAX_BATCH_PACKET_LEN || head.is_some_and(|h| h.len() > MAX_BATCH_PACKET_LEN)
        {
            return None;
        }
        let group = self
            .0
            .iter()
            .find_map(|viewer| viewer.as_ref().as_ref().java()?.tick_packets.group())?;
        let mut frame = group.lock().unwrap_or_else(PoisonError::into_inner);
        let range = frame.record(body, head);
        let count = 1 + usize::from(head.is_some());
        let BatchData { slots, packets, .. } = &mut *frame;
        let mut slots = slots.iter_mut().peekable();
        let mut individual = Vec::new();
        for viewer in &self.0 {
            let receiver = viewer.as_ref().as_ref();
            let id = key(receiver);
            while slots.peek().is_some_and(|slot| slot.member.key() < id) {
                slots.next();
            }
            let Some(slot) =
                slots.next_if(|slot| slot.member.key() == id && slot.buffer.holds != 0)
            else {
                individual.push(viewer.as_ref());
                continue;
            };
            let Some(java) = receiver.java() else {
                continue;
            };
            if !ready(viewer)
                || java.version.load() != CURRENT_MC_VERSION
                || java.outgoing_packet_queue_send.is_closed()
                || java.pending_bytes.load(Ordering::Relaxed) >= limit
            {
                individual.push(viewer.as_ref());
                continue;
            }
            if java.tick_packets.is_closed(&java.close_token) {
                continue;
            }
            // Overflow can trigger a disconnect that needs this lock to flush the connection.
            if super::try_reserve(&java.pending_bytes, range.len() - SHORT_HEADER * count).is_err()
            {
                individual.push(viewer.as_ref());
                continue;
            }
            if slot.tail.end != range.start
                || slot.buffer.full(count, slot.tail.len() + range.len())
            {
                slot.commit(packets).make_space(java, count, range.len());
                slot.tail.start = range.start;
            }
            slot.tail.end = range.end;
            slot.buffer.count += count;
        }
        Some(individual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disjoint_frames_keep_packet_order_for_a_viewer_watching_both_crowds()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{entity::ai::test_support, world::entity_tracker::TrackedEntity};
        use pumpkin_data::dimension::Dimension;
        use pumpkin_protocol::{
            MultiVersionJavaPacket, ServerPacket,
            java::{
                client::play::{CHeadRot, CKeepAlive},
                packet_decoder::TCPNetworkDecoder,
            },
        };
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
        use std::num::NonZeroU8;
        use tokio::io::BufReader;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut players = Vec::new();
        let mut readers = Vec::new();
        for i in 0..2 * MIN_GROUP_SIZE {
            let (player, peer) =
                test_support::java_sound_recipient(&server, &world, &format!("Crowd{i}"))?;
            players.push(player);
            readers.push(TCPNetworkDecoder::new(BufReader::new(peer)));
        }
        let actors = [0, 1].map(|i| TrackedEntity::new(players[i].clone(), 64, 1, false));
        for (i, player) in players.iter().enumerate().skip(2) {
            actors[i % 2].add_pairing(player);
        }
        actors[0].add_pairing(&players[3]);
        for (player, reader) in players.iter().zip(&mut readers) {
            let java = player.client.java().ok_or("Missing Java client")?;
            assert!(java.try_send_packet(&CKeepAlive::new(1)));
            test_support::read_java_packets_through_marker(reader, CURRENT_MC_VERSION, 1).await?;
        }

        let begin = |x, z| {
            for (i, player) in players.iter().enumerate() {
                let side = if i.is_multiple_of(2) { -1 } else { 1 };
                player.watched_section.store(Cylindrical::new(
                    Vector2::new(side * x, side * z),
                    NonZeroU8::new(3).unwrap(),
                ));
            }
            world.packet_batch(players.iter().rev().map(AsRef::as_ref))
        };
        let frame = |i: usize| players[i].client.java()?.tick_packets.group();
        for (x, z, split) in [(5, 0, false), (7, 0, true), (0, 7, true)] {
            let _batch = begin(x, z);
            let left = frame(0).ok_or("Missing first frame")?;
            let right = frame(1).ok_or("Missing second frame")?;
            assert_eq!(!Arc::ptr_eq(&left, &right), split);
            for i in 2..players.len() {
                let expected = if i.is_multiple_of(2) { &left } else { &right };
                assert!(Arc::ptr_eq(expected, &frame(i).ok_or("Missing viewer")?));
            }
        }
        let batch = begin(0, 7);
        let packet = |i: usize, angle| CHeadRot::new(actors[i].entity_id.into(), angle);
        actors[1].send_to_tracking_players(&packet(1, 1), &world);
        actors[0].send_to_tracking_players(&packet(0, 2), &world);
        actors[0].forget_player(&players[3]);
        actors[0].send_to_tracking_players(&packet(0, 3), &world);
        actors[1].send_to_tracking_players(&packet(1, 4), &world);
        drop(batch);
        for (i, (player, reader)) in players.iter().zip(&mut readers).enumerate() {
            let java = player.client.java().ok_or("Missing Java client")?;
            assert!(java.try_send_packet(&CKeepAlive::new(2)));
            let received =
                test_support::read_java_packets_through_marker(reader, CURRENT_MC_VERSION, 2)
                    .await?;
            let expected = match i {
                0 | 1 => vec![],
                3 => vec![packet(1, 1), packet(0, 2), packet(1, 4)],
                _ if i.is_multiple_of(2) => vec![packet(0, 2), packet(0, 3)],
                _ => vec![packet(1, 1), packet(1, 4)],
            };
            assert_eq!(received.len(), expected.len(), "viewer {i}");
            for (raw, head) in received.iter().zip(expected) {
                assert_eq!(raw.id, CHeadRot::to_id(CURRENT_MC_VERSION));
                assert_eq!(
                    CHeadRot::read(&mut raw.payload.as_ref(), &CURRENT_MC_VERSION)?,
                    head
                );
            }
            assert_eq!(player.client.pending_bytes(), 0);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn overflow_wakes_the_connection_after_releasing_the_broadcast()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{entity::ai::test_support, net::MAX_PENDING_BYTES};
        use pumpkin_data::dimension::Dimension;
        struct Client(Arc<ClientPlatform>);
        impl AsRef<Arc<ClientPlatform>> for Client {
            fn as_ref(&self) -> &Arc<ClientPlatform> {
                &self.0
            }
        }
        struct Check {
            frame: Weak<Mutex<BatchData>>,
            packets: Weak<TickPackets>,
            unlocked: AtomicBool,
        }
        impl Wake for Check {
            fn wake(self: Arc<Self>) {
                let unlocked = self
                    .packets
                    .upgrade()
                    .is_some_and(|packets| packets.queue.try_lock().is_ok())
                    && self
                        .frame
                        .upgrade()
                        .is_some_and(|frame| frame.try_lock().is_ok());
                self.unlocked.store(unlocked, Ordering::Release);
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut players = Vec::new();
        for i in 0..MIN_GROUP_SIZE {
            players.push(test_support::java_sound_recipient(
                &server,
                &world,
                &format!("Client{i}"),
            )?);
        }
        let clients: Vec<_> = players
            .iter()
            .map(|(p, _)| Arc::new(Client(p.client.clone())))
            .collect();
        let audience = BatchRecipients::new(clients.iter()).ok_or("Missing broadcast audience")?;
        let batch = world.packet_batch(players.iter().map(|(player, _)| player.as_ref()));
        let mut checks = Vec::new();
        for client in &clients[..2] {
            let java = client.0.java().ok_or("Missing Java connection")?;
            let frame = match &*java.tick_packets.lock() {
                BatchQueue::Group { group, .. } => Arc::downgrade(group),
                BatchQueue::Local(..) => return Err("Missing shared batch".into()),
            };
            let check = Arc::new(Check {
                frame,
                packets: Arc::downgrade(&java.tick_packets),
                unlocked: AtomicBool::new(false),
            });
            let mut cancelled = Box::pin(java.close_token.clone().cancelled_owned());
            let waker = Waker::from(check.clone());
            assert!(
                cancelled
                    .as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            java.pending_bytes
                .store(MAX_PENDING_BYTES, Ordering::Relaxed);
            checks.push((check, cancelled, java));
        }
        let body = Bytes::from_static(&[9]);
        checks[0].2.enqueue_unobserved_update(&body, None);
        let remaining = audience
            .send(&body, None, usize::MAX, |_| true)
            .ok_or("Missing group")?;
        for client in remaining {
            client
                .0
                .java()
                .ok_or("Missing recipient")?
                .enqueue_unobserved_update(&body, None);
        }
        for (check, _future, java) in checks {
            assert!(java.is_closed());
            assert_eq!(
                java.pending_bytes.swap(0, Ordering::Relaxed),
                MAX_PENDING_BYTES
            );
            java.await_close_interrupt().await;
            assert!(check.unlocked.load(Ordering::Acquire));
        }
        for client in &clients[2..] {
            let java = client.0.java().ok_or("Missing Java client")?;
            assert_eq!(java.pending_bytes.load(Ordering::Relaxed), 1);
        }
        drop(batch);
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn cancellation_before_or_after_registration_stops_group_sends() {
        for closed in [false, true] {
            let token = CancellationToken::new();
            let writer = token.clone();
            if closed {
                writer.cancel();
            }
            let packets = TickPackets::new(&token);
            assert_eq!(packets.is_closed(&token), closed);
            writer.cancel();
            assert!(packets.is_closed(&token));
        }
    }
}
