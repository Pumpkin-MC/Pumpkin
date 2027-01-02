//! A group shares one packet stream. Each viewer skips updates for actors it cannot see.

use super::super::{MAX_BATCH_PACKETS, SHORT_HEADER, append_short_frame};
use super::{
    Arc, AtomicBool, AtomicUsize, BatchData, Bytes, CURRENT_MC_VERSION, ClientPlatform, JavaClient,
    MAX_BATCH_BYTES, MAX_BATCH_PACKET_LEN, MIN_GROUP_SIZE, Ordering, PacketBuffer, PoisonError,
    key,
};
use crate::net::decrement_pending_bytes;
use rustc_hash::FxHashMap;
use std::sync::{Mutex, OnceLock, Weak};
use uuid::Uuid;

const MAX_INDIVIDUAL: usize = 8;

#[derive(Clone)]
pub(super) struct BatchMember {
    pub id: Uuid,
    pub client: Weak<ClientPlatform>,
}

impl BatchMember {
    pub(super) fn key(&self) -> usize {
        self.client.as_ptr().addr()
    }

    fn paired<T: AsRef<Arc<ClientPlatform>>>(&self, viewers: &FxHashMap<Uuid, Arc<T>>) -> bool {
        viewers
            .get(&self.id)
            .is_some_and(|viewer| self.key() == key(viewer.as_ref().as_ref()))
    }
}

pub(super) struct BatchMembers {
    members: Box<[BatchMember]>,
    by_connection: OnceLock<FxHashMap<usize, usize>>,
}

impl BatchMembers {
    fn index(&self) -> &FxHashMap<usize, usize> {
        self.by_connection.get_or_init(|| {
            self.members
                .iter()
                .enumerate()
                .map(|(i, m)| (m.key(), i))
                .collect()
        })
    }
}

struct BatchRouting {
    roster: Arc<BatchMembers>,
    exceptions: Option<RecipientFilter>,
}

struct RecipientFilter {
    omit: Vec<usize>,
    outside: Vec<Uuid>,
}

impl RecipientFilter {
    fn new<T: AsRef<Arc<ClientPlatform>>>(
        members: &[BatchMember],
        viewers: &FxHashMap<Uuid, Arc<T>>,
    ) -> Option<Self> {
        let mut omit = Vec::new();
        for (index, member) in members.iter().enumerate() {
            if !member.paired(viewers) {
                if omit.len() >= members.len() / 2 {
                    return None;
                }
                omit.push(index);
            }
        }
        let mut outside = Vec::new();
        if viewers.len() != members.len() - omit.len() {
            for (id, viewer) in viewers {
                let client = viewer.as_ref().as_ref();
                if client.java().is_some()
                    && members
                        .binary_search_by_key(&key(client), BatchMember::key)
                        .ok()
                        .is_none_or(|index| members[index].id != *id)
                {
                    if outside.len() == MAX_INDIVIDUAL {
                        return None;
                    }
                    outside.push(*id);
                }
            }
        }
        Some(Self { omit, outside })
    }
}

/// Caches an actor's recipients until a pairing or the batch membership changes.
#[derive(Default)]
pub struct SharedRecipients(Mutex<Option<BatchRouting>>);

impl SharedRecipients {
    #[cfg(test)]
    pub(crate) fn has_shared_route(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|route| route.exceptions.is_some())
    }

    pub(crate) fn send<'a, T: AsRef<Arc<ClientPlatform>>>(
        &self,
        actor: &ClientPlatform,
        viewers: &FxHashMap<Uuid, Arc<T>>,
        behind: impl ExactSizeIterator<Item = &'a Uuid>,
        body: &Bytes,
        head: Option<&Bytes>,
        limit: usize,
    ) -> Option<Vec<Uuid>> {
        if viewers.len() + 1 < MIN_GROUP_SIZE
            || body.len() > MAX_BATCH_PACKET_LEN
            || head.is_some_and(|h| h.len() > MAX_BATCH_PACKET_LEN)
        {
            return None;
        }
        let group = actor.java()?.tick_packets.group()?;
        let mut frame = group.lock().unwrap_or_else(PoisonError::into_inner);
        if frame.individual
            || viewers.len() * 2 < frame.slots.len()
            || behind.len() > frame.slots.len() / 2
        {
            return None;
        }
        let mut cached = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let roster = frame.roster(cached.as_ref().map(|route| &route.roster));
        if cached
            .as_ref()
            .is_none_or(|route| !Arc::ptr_eq(&route.roster, roster))
        {
            // Cache a failed match to avoid rescanning large groups on every update.
            *cached = Some(BatchRouting {
                roster: roster.clone(),
                exceptions: RecipientFilter::new(&roster.members, viewers),
            });
        }
        let route = cached.as_ref()?;
        let exceptions = route.exceptions.as_ref()?;
        let count = 1 + usize::from(head.is_some());
        let size = SHORT_HEADER * count + body.len() + head.map_or(0, Bytes::len);
        if frame.stream.as_ref().is_some_and(|stream| {
            frame.packets.len() + size > stream.max_bytes
                || stream.count + count > stream.max_frames
                || stream.disconnected.load(Ordering::Acquire)
        }) {
            frame.finish_stream();
        }
        if frame.stream.is_none() {
            let Some(stream) = frame.open_stream(size, count, limit) else {
                frame.individual = true;
                return None;
            };
            frame.stream = Some(stream);
        }
        // A pending correction blocks only this actor's movement deltas.
        let deferred = behind.filter_map(|id| {
            let viewer = viewers.get(id)?;
            let index = *route.roster.index().get(&key(viewer.as_ref().as_ref()))?;
            (route.roster.members[index].id == *id).then_some(index)
        });
        let stream = frame.stream.as_ref()?;
        let mut others = exceptions.outside.clone();
        for &index in &stream.individual {
            let member = &route.roster.members[index];
            if member.paired(viewers) {
                others.push(member.id);
            }
        }
        frame.append(
            exceptions.omit.iter().copied().chain(deferred),
            body,
            head,
            size,
            count,
        )?;
        Some(others)
    }
}

struct Recipient {
    pending: Arc<AtomicUsize>,
    unused: usize,
    receives: bool,
    offset: usize,
    frames: usize,
}

impl Recipient {
    fn reserve(client: &JavaClient, bytes: usize, limit: usize) -> Option<Self> {
        let pending = &client.pending_bytes;
        pending
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |value| {
                value.checked_add(bytes).filter(|n| *n < limit)
            })
            .ok()?;
        Some(Self {
            pending: pending.clone(),
            unused: bytes,
            receives: false,
            offset: 0,
            frames: 0,
        })
    }

    fn copy_to(&mut self, out: &mut PacketBuffer, data: &[u8], count: usize) {
        let slice = &data[self.offset..];
        let frames = count - self.frames;
        out.packets.extend_from_slice(slice);
        out.count += frames;
        self.unused -= slice.len() - SHORT_HEADER * frames;
    }
}

impl Drop for Recipient {
    fn drop(&mut self) {
        decrement_pending_bytes(&self.pending, self.unused);
    }
}

pub(super) struct PacketStream {
    recipients: Vec<Option<Recipient>>,
    individual: Vec<usize>,
    max_individual: usize,
    disconnected: Arc<AtomicBool>,
    max_bytes: usize,
    max_frames: usize,
    moves: usize,
    count: usize,
}

impl BatchData {
    // Reuse requires the same connection in each slot. Weak references prevent address reuse.
    fn roster(&mut self, prior: Option<&Arc<BatchMembers>>) -> &Arc<BatchMembers> {
        self.roster.get_or_insert_with(|| {
            let matches = |roster: &BatchMembers| {
                roster.members.len() == self.slots.len()
                    && roster
                        .members
                        .iter()
                        .zip(&self.slots)
                        .all(|(a, b)| a.id == b.member.id && a.client.ptr_eq(&b.member.client))
            };
            if let Some(previous) = self.previous.upgrade()
                && matches(&previous)
            {
                return previous;
            }
            if let Some(previous) = prior
                && matches(previous)
            {
                return previous.clone();
            }
            Arc::new(BatchMembers {
                members: self.slots.iter().map(|slot| slot.member.clone()).collect(),
                by_connection: OnceLock::new(),
            })
        })
    }

    // Footsteps and swings can reach a different set of viewers than movement.
    pub(super) fn send_filtered<'a>(
        &mut self,
        clients: &[&'a Arc<ClientPlatform>],
        data: &Bytes,
    ) -> Option<Vec<&'a JavaClient>> {
        let stream = self.stream.as_mut()?;
        let end = self.packets.len() + SHORT_HEADER + data.len();
        if end > stream.max_bytes
            || stream.count == stream.max_frames
            || stream.disconnected.load(Ordering::Acquire)
        {
            self.finish_stream();
            return None;
        }
        let by_connection = self.roster.as_ref()?.index();
        // A private send splits the viewer from the stream. Exceeding the split limit flushes everyone.
        let active = stream.recipients.len() - stream.individual.len();
        let splits = stream.max_individual - stream.individual.len();
        let mut deferred = [0; MAX_INDIVIDUAL];
        let deferred = &mut deferred[..splits.min(active.saturating_sub(1) / 2)];
        let mut matched = 0;
        let mut receivers = Vec::new();
        for client in clients {
            let Some(java) = client.java() else {
                continue;
            };
            if let Some(&index) = by_connection.get(&key(client))
                && let Some(recipient) = &mut stream.recipients[index]
                && java.version.load() == CURRENT_MC_VERSION
                && !java.outgoing_packet_queue_send.is_closed()
            {
                if let Some(slot) = deferred.get_mut(matched) {
                    *slot = index;
                } else {
                    recipient.receives = true;
                }
                matched += 1;
            } else {
                receivers.push(java);
            }
        }
        if matched <= deferred.len() {
            return None;
        }
        for &index in deferred.iter() {
            if let Some(recipient) = &mut stream.recipients[index] {
                recipient.receives = true;
            }
        }
        for (target, slot) in stream.recipients.iter_mut().zip(&mut self.slots) {
            if let Some(target) = target
                && !std::mem::take(&mut target.receives)
            {
                target.copy_to(&mut slot.buffer, &self.packets, stream.count);
                target.offset = end;
                target.frames = stream.count + 1;
            }
        }
        append_short_frame(&mut self.packets, data);
        stream.count += 1;
        Some(receivers)
    }

    // The group lock protects each slot. Taking a connection lock here would invert the lock order.
    fn open_stream(&mut self, size: usize, count: usize, limit: usize) -> Option<PacketStream> {
        for slot in &mut self.slots {
            slot.commit(&self.packets);
        }
        self.packets.clear();
        let disconnected = Arc::new(AtomicBool::new(false));
        let mut max_bytes = MAX_BATCH_BYTES;
        let mut max_frames = MAX_BATCH_PACKETS;
        let mut clients = Vec::with_capacity(self.slots.len());
        let mut individual = Vec::new();
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.buffer.holds == 0 {
                individual.push(index);
                continue;
            }
            let client = slot.member.client.upgrade()?;
            let java = client.java()?;
            let watch = java.tick_packets.close.as_ref()?;
            *watch
                .flag
                .stream
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&disconnected);
            if java.version.load() != CURRENT_MC_VERSION
                || java.outgoing_packet_queue_send.is_closed()
                || java.is_closed()
            {
                individual.push(index);
                continue;
            }
            let buffer = &mut slot.buffer;
            // One nearly full buffer would limit the whole group to a few more packets.
            buffer.make_space(java, count * MIN_GROUP_SIZE, size * MIN_GROUP_SIZE);
            max_bytes = max_bytes.min(MAX_BATCH_BYTES - buffer.packets.len());
            max_frames = max_frames.min(MAX_BATCH_PACKETS - buffer.count);
            clients.push((index, client));
        }
        let mut recipients = Vec::with_capacity(self.slots.len());
        recipients.resize_with(self.slots.len(), || None);
        for (index, client) in clients {
            recipients[index] = Recipient::reserve(client.java()?, max_bytes, limit);
            if recipients[index].is_none() {
                individual.push(index);
            }
        }
        if individual.len() > self.slots.len() / 2 {
            return None;
        }
        // Allow a few more splits even if some viewers were too slow to join the stream.
        let max_individual = (individual.len() + MAX_INDIVIDUAL).min(self.slots.len() / 2);
        Some(PacketStream {
            recipients,
            individual,
            max_individual,
            disconnected,
            max_bytes,
            max_frames,
            moves: 0,
            count: 0,
        })
    }

    // Private writes must follow all the packets this connection has already accepted.
    pub(super) fn separate(&mut self, index: usize) {
        let Some(stream) = self.stream.as_mut() else {
            return;
        };
        let Some(mut recipient) = stream.recipients[index].take() else {
            return;
        };
        recipient.copy_to(&mut self.slots[index].buffer, &self.packets, stream.count);
        if stream.individual.len() >= stream.max_individual {
            self.finish_stream();
        } else {
            stream.individual.push(index);
        }
    }

    pub(super) fn finish_stream(&mut self) {
        if let Some(stream) = self.stream.take() {
            if stream.moves < MIN_GROUP_SIZE {
                self.short_streams += 1;
                self.individual = self.short_streams >= 3;
            }
            for (recipient, slot) in stream.recipients.into_iter().zip(&mut self.slots) {
                if let Some(mut recipient) = recipient {
                    recipient.copy_to(&mut slot.buffer, &self.packets, stream.count);
                }
            }
            self.packets.clear();
        }
    }

    fn append(
        &mut self,
        omit: impl Iterator<Item = usize>,
        body: &Bytes,
        head: Option<&Bytes>,
        size: usize,
        count: usize,
    ) -> Option<()> {
        let stream = self.stream.as_mut()?;
        if stream.disconnected.load(Ordering::Acquire) {
            self.finish_stream();
            return None;
        }
        // Corrections only apply to paired viewers, so no slot appears twice.
        for index in omit {
            if let Some(recipient) = &mut stream.recipients[index] {
                recipient.copy_to(&mut self.slots[index].buffer, &self.packets, stream.count);
                recipient.offset = self.packets.len() + size;
                recipient.frames = stream.count + count;
            }
        }
        for packet in std::iter::once(body).chain(head) {
            append_short_frame(&mut self.packets, packet);
        }
        stream.count += count;
        stream.moves += 1;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::PacketBatch;
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;

    #[tokio::test]
    async fn a_new_first_sender_keeps_unchanged_routes_until_a_connection_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        struct CountedViewer<'a>(Arc<ClientPlatform>, &'a AtomicUsize);
        impl AsRef<Arc<ClientPlatform>> for CountedViewer<'_> {
            fn as_ref(&self) -> &Arc<ClientPlatform> {
                self.1.fetch_add(1, Ordering::Relaxed);
                &self.0
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let count = MIN_GROUP_SIZE + 2;
        let mut clients = Vec::new();
        for i in 0..=count {
            clients.push(test_support::java_sound_recipient(
                &server,
                &world,
                &format!("Route{i}"),
            )?);
        }
        clients.sort_unstable_by_key(|(p, _)| key(&p.client));
        let begin = |omit| {
            let batch = clients.iter().enumerate().filter(|(i, _)| *i != omit);
            world.packet_batch(batch.rev().map(|(_, (p, _))| p.as_ref()))
        };
        let accesses = AtomicUsize::new(0);
        let mut viewers = FxHashMap::default();
        for (player, _) in &clients[2..count] {
            let viewer = CountedViewer(player.client.clone(), &accesses);
            viewers.insert(player.gameprofile.id, Arc::new(viewer));
        }
        let stable = SharedRecipients::default();
        let data = Bytes::from_static(&[9]);
        let send = |audience: &SharedRecipients, i: usize| {
            let actor = &clients[i].0;
            audience.send(
                &actor.client,
                &viewers,
                std::iter::empty(),
                &data,
                None,
                usize::MAX,
            )
        };

        let group = begin(count);
        assert_eq!(send(&stable, 0), Some(Vec::new()));
        drop(group);

        let group = begin(count);
        assert_eq!(send(&SharedRecipients::default(), 1), Some(Vec::new()));
        let before = accesses.load(Ordering::Relaxed);
        assert_eq!(send(&stable, 0), Some(Vec::new()));
        assert_eq!(
            accesses.load(Ordering::Relaxed),
            before,
            "the second actor scanned the same viewers again"
        );
        drop(group);

        let group = begin(count - 1);
        assert_eq!(
            send(&stable, 0),
            Some(vec![clients[count - 1].0.gameprofile.id])
        );
        drop(group);
        server.shutdown().await;
        Ok(())
    }

    struct Viewer(Arc<ClientPlatform>);
    impl AsRef<Arc<ClientPlatform>> for Viewer {
        fn as_ref(&self) -> &Arc<ClientPlatform> {
            &self.0
        }
    }

    #[tokio::test]
    async fn a_sparse_broadcast_leaves_the_movement_stream_untouched()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut clients = Vec::new();
        for i in 0..2 * MIN_GROUP_SIZE {
            clients.push(test_support::java_sound_recipient(
                &server,
                &world,
                &format!("Sparse{i}"),
            )?);
        }
        let members = &clients[..=MIN_GROUP_SIZE];
        let batch = world.packet_batch(members.iter().map(|(p, _)| p.as_ref()));
        let viewers = members
            .iter()
            .map(|(p, _)| (p.gameprofile.id, Arc::new(Viewer(p.client.clone()))))
            .collect();
        let actor = &members[0].0.client;
        let movement = Bytes::from_static(&[9]);
        assert_eq!(
            SharedRecipients::default().send(
                actor,
                &viewers,
                std::iter::empty(),
                &movement,
                None,
                usize::MAX
            ),
            Some(Vec::new())
        );
        let group = actor.java().unwrap().tick_packets.group().unwrap();
        let targets: Vec<_> = clients.iter().map(|(p, _)| &p.client).collect();
        let sound = Bytes::from_static(&[10]);
        assert!(!PacketBatch::send_filtered(
            &targets[MIN_GROUP_SIZE..],
            &sound
        ));
        assert!(PacketBatch::send_filtered(
            &targets[..MIN_GROUP_SIZE],
            &sound
        ));
        {
            let mut frame = group.lock().unwrap();
            frame.finish_stream();
            for slot in &frame.slots {
                let mut expected = Vec::new();
                append_short_frame(&mut expected, &movement);
                if slot.member.key() != key(targets[MIN_GROUP_SIZE]) {
                    append_short_frame(&mut expected, &sound);
                }
                assert_eq!(slot.buffer.packets, expected);
            }
        }
        drop(batch);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_split_batch_keeps_only_small_lists_of_exceptions()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut clients = Vec::new();
        for i in 0..=(MIN_GROUP_SIZE + MAX_INDIVIDUAL) {
            clients.push(test_support::java_sound_recipient(
                &server,
                &world,
                &format!("Split{i}"),
            )?);
        }
        let mut members: Vec<_> = clients
            .iter()
            .take(MIN_GROUP_SIZE)
            .map(|(p, _)| BatchMember {
                id: p.gameprofile.id,
                client: Arc::downgrade(&p.client),
            })
            .collect();
        members.sort_unstable_by_key(BatchMember::key);
        let mut viewers = FxHashMap::default();
        for (index, (player, _)) in clients.iter().enumerate() {
            viewers.insert(
                player.gameprofile.id,
                Arc::new(Viewer(player.client.clone())),
            );
            if index + 1 == MIN_GROUP_SIZE + MAX_INDIVIDUAL {
                let small =
                    RecipientFilter::new(&members, &viewers).ok_or("Missing sparse route")?;
                assert_eq!(small.outside.len(), MAX_INDIVIDUAL);
                assert!(small.omit.is_empty());
            }
        }
        assert!(RecipientFilter::new(&members, &viewers).is_none());
        viewers.retain(|id, _| members[..MIN_GROUP_SIZE / 2].iter().any(|m| m.id == *id));
        assert_eq!(
            RecipientFilter::new(&members, &viewers).unwrap().omit.len(),
            MIN_GROUP_SIZE / 2
        );
        viewers.remove(&members[0].id);
        assert!(RecipientFilter::new(&members, &viewers).is_none());
        server.shutdown().await;
        Ok(())
    }
}
