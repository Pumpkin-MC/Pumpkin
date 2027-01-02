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

fn limited_client(capacity: usize) -> JavaClient {
    let (mut client, _peer) = buffered_client();
    let (send, recv) = tokio::sync::mpsc::channel(capacity);
    client.outgoing_packet_queue_send = send;
    client.outgoing_packet_queue_recv = Some(recv);
    client
}

#[tokio::test]
async fn a_chunk_waiting_for_its_queue_cannot_undo_a_newer_update() {
    use crate::net::{
        ClientPlatform,
        chunk_sender::{ChunkSender, PreparedBatch, PreparedChunk},
    };
    use pumpkin_util::{math::vector2::Vector2, version::JavaMinecraftVersion};
    use pumpkin_world::chunk::ChunkData;
    let position = Vector2::new(0, 0);
    let chunk = ChunkData::empty_sync(0, 0);
    let batch = PreparedBatch {
        chunks: vec![PreparedChunk {
            position,
            chunk: chunk.clone(),
        }],
        loaded_chunks: Arc::default(),
        biome_zoom_seed: 0,
        has_skylight: true,
        offer: 0,
        epoch_snapshot: 0,
        // This version sends no batch header, so the chunk itself waits for a queue slot.
        target_version: JavaMinecraftVersion::V_1_20,
    };
    let (client, _peer) = buffered_client();
    let platform = ClientPlatform::Java(client);
    let client = platform.java().unwrap();
    let mut sender = ChunkSender::new();
    sender.enqueue_chunk(position);
    let mut cache = rustc_hash::FxHashMap::default();
    let encoded = ChunkSender::encode_batch(&batch, &mut cache);
    assert_eq!(encoded.len(), 1);
    let committed = std::thread::scope(|scope| {
        let waiting = client.tick_packets.with_buffer(|_| {
            let posted = scope.spawn(|| sender.commit_batch(&batch, &encoded, &platform, 0));
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while client.pending_bytes.load(Ordering::Acquire) == 0 {
                assert!(std::time::Instant::now() < until);
                std::thread::yield_now();
            }
            chunk
                .block_entity_snapshot_revision
                .fetch_add(1, Ordering::Release);
            posted
        });
        waiting.join().unwrap()
    });
    assert!(committed.sent.is_empty() && committed.awaiting.is_empty());
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
    let next = ChunkSender::encode_batch(&batch, &mut cache);
    assert_eq!(
        sender.commit_batch(&batch, &next, &platform, 0).sent,
        [position]
    );
}

#[tokio::test(start_paused = true)]
async fn a_stalled_observer_has_a_bounded_queue_even_for_tiny_packets() {
    let (mut client, _peer) = buffered_client();
    let (ready, started) = oneshot::channel();
    let (resume, wait) = oneshot::channel();
    let blocked: Transform = Box::new(move |data| {
        Box::pin(async move {
            ready.send(()).unwrap();
            wait.await.unwrap();
            Transformed {
                packet: Some(data),
                extras: Vec::new(),
            }
        })
    });
    client.reserve_bytes(1).unwrap();
    assert!(client.queue_outgoing(packet(1).with_transform(Some(blocked))));
    client.start_outgoing_packet_task();
    started.await.unwrap();

    // Each of the other 999 players sends a body rotation and a head rotation per tick.
    for _ in 0..8 {
        for _ in 0..999 * 2 {
            let cancel: Transform = Box::new(|_| {
                Box::pin(std::future::ready(Transformed {
                    packet: None,
                    extras: Vec::new(),
                }))
            });
            client.reserve_bytes(1).unwrap();
            assert!(client.queue_outgoing(packet(2).with_transform(Some(cancel))));
        }
        client.flush_channel();
    }
    let queued_bytes = 1 + 8 * 999 * 2;
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), queued_bytes);
    for _ in 0..client.outgoing_packet_queue_send.capacity() {
        client.flush_channel();
    }
    assert!(!client.is_closed());
    client.reserve_bytes(1).unwrap();
    assert!(!client.queue_outgoing(packet(3).with_transform(Some(transform(None, &[])))));
    assert!(client.is_closed());
    assert!(!client.try_enqueue_raw_packet_direct(4, &[]));
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), queued_bytes);
    tokio::time::timeout(DISCONNECT_FLUSH_TIMEOUT, client.await_close_interrupt())
        .await
        .unwrap();
    resume.send(()).unwrap();
    tokio::time::timeout(DISCONNECT_FLUSH_TIMEOUT, client.await_tasks())
        .await
        .unwrap();
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn rejected_barriers_do_not_count_as_pending_flushes() {
    for on_release in [false, true] {
        let client = limited_client(1);
        client.flush_channel();
        assert_eq!(client.outgoing_packet_queue_send.capacity(), 0);
        assert!(!client.is_closed());
        if on_release {
            client.tick_packets.with_buffer(|buffer| buffer.holds = 1);
            assert!(!client.tick_packets.should_flush());
            client.finish_packet_batch();
        } else {
            client.flush_channel();
        }
        assert!(client.is_closed());
        assert_eq!(client.tick_packets.barriers.load(Ordering::Acquire), 1);
        assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
    }
}

#[tokio::test]
async fn idle_ticks_leave_room_for_a_forced_flush() {
    let mut client = limited_client(1);
    let mut rx = client.outgoing_packet_queue_recv.take().unwrap();
    for _ in 0..3 {
        client.suspend_flushing();
        client.resume_flushing();
    }
    assert!(rx.is_empty());
    assert!(!client.is_closed());
    client.flush_channel();
    assert!(matches!(rx.try_recv(), Ok(OutgoingPacket::Flush)));
    assert_eq!(client.tick_packets.barriers.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn the_last_batch_and_its_barrier_share_one_queue_slot() {
    let mut client = limited_client(1);
    client.suspend_flushing();
    client.suspend_flushing();
    assert!(client.try_enqueue_raw_packet_direct(7, &[1]));
    client.resume_flushing();
    assert_eq!(client.outgoing_packet_queue_send.capacity(), 1);
    client.resume_flushing();
    assert!(!client.is_closed());
    let mut rx = client.outgoing_packet_queue_recv.take().unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(OutgoingPacket::Data {
            group: PacketGroup::Batch { tick_end: true, .. },
            reserved: 2,
            ..
        })
    ));
    assert!(rx.is_empty());
    assert_eq!(client.tick_packets.barriers.load(Ordering::Acquire), 1);
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), 2);
}

#[tokio::test]
async fn the_writer_yields_when_a_packed_tick_end_consumes_its_remaining_budget() {
    let mut client = limited_client(1);
    let mut rx = client.outgoing_packet_queue_recv.take().unwrap();
    client.suspend_flushing();
    assert!(client.try_enqueue_raw_packet_direct(7, &[1]));
    client.resume_flushing();
    let first = OutgoingPacket::normal(Bytes::from(vec![0; WRITER_QUANTUM_BYTES - 2]));
    let turn = drain_until_barrier(first, &mut rx, false);
    assert_eq!(turn.packets.len(), 2);
    assert!(turn.flush == FlushRequest::Always);
    assert!(turn.exhausted);
}

#[tokio::test]
async fn a_rejected_tick_end_releases_its_batch_without_counting_a_barrier() {
    let client = limited_client(1);
    client.suspend_flushing();
    assert!(client.try_enqueue_raw_packet_direct(7, &[1]));
    let _permit = client.outgoing_packet_queue_send.try_reserve().unwrap();
    client.resume_flushing();
    assert!(client.is_closed());
    assert_eq!(client.tick_packets.barriers.load(Ordering::Acquire), 0);
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn a_writer_that_took_the_local_tail_still_gets_the_next_barrier() {
    let mut client = limited_client(1);
    let mut rx = client.outgoing_packet_queue_recv.take().unwrap();
    client.flush_channel();
    assert!(matches!(rx.try_recv(), Ok(OutgoingPacket::Flush)));
    assert!(client.try_enqueue_raw_packet_direct(7, &[1]));
    let ctx = WriterCtx {
        close_token: client.close_token.clone(),
        tick_packets: client.tick_packets.clone(),
        pending_bytes: client.pending_bytes.clone(),
        in_transform: client.writer_in_transform.clone(),
        id: client.id,
    };
    let mut interval = tokio::time::interval(TICK_FLUSH_INTERVAL);
    let step = next_step(&mut rx, &mut interval, &FlushState::new(), &ctx).await;
    assert!(matches!(
        step,
        WriterStep::Packet(OutgoingPacket::Data { .. })
    ));
    client.suspend_flushing();
    client.resume_flushing();
    assert!(matches!(rx.try_recv(), Ok(OutgoingPacket::Flush)));
}

#[tokio::test]
async fn a_rejected_completion_can_reenter_after_the_buffered_prefix() {
    use std::task::{Wake, Waker};

    struct Check(Arc<JavaClient>, AtomicBool);
    impl Wake for Check {
        fn wake(self: Arc<Self>) {
            assert!(self.0.is_closed());
            assert_eq!(self.0.pending_bytes.load(Ordering::Acquire), 2);
            self.0.flush_channel();
            self.1.store(true, Ordering::Release);
        }
    }

    let client = Arc::new(limited_client(1));
    client.suspend_flushing();
    assert!(client.try_enqueue_raw_packet_direct(5, &[9]));
    let (completion, mut written) = oneshot::channel();
    let check = Arc::new(Check(client.clone(), AtomicBool::new(false)));
    let waker = Waker::from(check.clone());
    assert!(
        Pin::new(&mut written)
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    client.reserve_bytes(1).unwrap();
    assert!(!client.queue_outgoing(OutgoingPacket::high_priority(
        Bytes::from_static(&[6]),
        completion,
    )));
    assert!(check.1.load(Ordering::Acquire));
    assert!(!written.await.unwrap());
    assert_eq!(client.outgoing_packet_queue_recv.as_ref().unwrap().len(), 1);
    assert_eq!(client.tick_packets.barriers.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn a_full_batch_uses_one_slot_and_refuses_a_new_tail_when_full() {
    let mut client = limited_client(1);
    client.suspend_flushing();
    for _ in 0..MAX_BATCH_PACKETS {
        assert!(client.try_enqueue_raw_packet_direct(1, &[]));
    }
    assert_eq!(client.outgoing_packet_queue_send.capacity(), 1);
    assert!(!client.try_enqueue_raw_packet_direct(2, &[]));
    assert!(client.is_closed());
    assert_eq!(
        client.pending_bytes.load(Ordering::Acquire),
        MAX_BATCH_PACKETS
    );
    let mut queue = client.outgoing_packet_queue_recv.take().unwrap();
    assert!(matches!(
        queue.try_recv(),
        Ok(OutgoingPacket::Data {
            group: PacketGroup::Batch { .. },
            reserved: MAX_BATCH_PACKETS,
            ..
        })
    ));
    assert!(!client.try_enqueue_raw_packet_direct(3, &[]));
    assert!(queue.is_empty());
}

#[tokio::test]
async fn movement_and_head_rotation_stay_together_at_a_batch_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, server, wait_for_java_packets};
    use crate::net::java::JavaClient;
    use crate::world::entity_tracker::TrackedEntity;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::java::client::play::{CHeadRot, CUpdateEntityRot};

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _actor_peer) = java_sound_recipient(&server, &world, "Actor")?;
    let (viewer, mut peer) = java_sound_recipient(&server, &world, "Viewer")?;
    let id = actor.entity_id().into();
    let tracked = TrackedEntity::new(actor, 64, 1, false);
    tracked.add_pairing(&viewer);
    wait_for_java_packets(&viewer, &mut peer).await?;
    let client = viewer.client.java().ok_or("Expected Java client")?;
    client.suspend_flushing();
    for _ in 1..MAX_BATCH_PACKETS {
        assert!(client.try_enqueue_raw_packet_direct(5, &[1]));
    }

    let body = CUpdateEntityRot::new(id, 32, 0, true);
    let head = CHeadRot::new(id, 32);
    tracked.send_player_move(&world, &body, Some(&head));
    let expected = [
        JavaClient::encode_packet(&body)?,
        JavaClient::encode_packet(&head)?,
    ];
    let mut queued = Vec::new();
    for data in expected {
        queued.extend_from_slice(&[data.len() as u8 + 1, 0]);
        queued.extend_from_slice(&data);
    }
    client
        .tick_packets
        .with_buffer(|b| assert_eq!(b.packets, queued));
    client.resume_flushing();
    wait_for_java_packets(&viewer, &mut peer).await?;
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn packed_updates_use_the_connections_compression_threshold() {
    let (client, _peer) = buffered_client();
    let body = Bytes::from_static(&[7, 8]);
    let head = Bytes::from(vec![9; MAX_BATCH_PACKET_LEN]);
    for minimum in [
        None,
        Some(0),
        Some(2),
        Some(3),
        Some(MAX_BATCH_PACKET_LEN),
        Some(256),
    ] {
        let mut writer = TCPNetworkEncoder::new(tokio::io::sink());
        if let Some(minimum) = minimum {
            writer.set_compression((minimum, 4));
        }
        let mut expected = Vec::new();
        writer.frame_packet(&body, &mut expected).unwrap();
        writer.frame_packet(&head, &mut expected).unwrap();

        let mut buffer = PacketBuffer::default();
        buffer.push(&client, &body, Some(&head));
        let original = buffer.packets.as_ptr();
        let mut packets = VecDeque::new();
        let mut flush = FlushRequest::None;
        buffer.take(false).unwrap().ingest(&mut flush, &mut packets);
        let (_, batch, actual, error) = frame_batch_maybe_offload(writer, packets.into())
            .await
            .unwrap();
        assert!(error.is_none());
        assert_eq!(batch[0].reserved, body.len() + head.len());
        assert_eq!(actual, expected);
        if minimum == Some(256) {
            assert_eq!(actual.as_ptr(), original);
        }
    }
}

#[tokio::test]
async fn a_packed_batch_holds_one_writer_buffer_and_keeps_a_pair_together() {
    let (mut client, _peer) = buffered_client();
    let mut queue = client.outgoing_packet_queue_recv.take().unwrap();
    client.tick_packets.with_buffer(|buffer| buffer.holds = 1);
    let packet = Bytes::from(vec![5; MAX_BATCH_PACKET_LEN]);
    let packed = packet.len() + SHORT_HEADER;
    for _ in 0..MAX_BATCH_BYTES / packed {
        client.enqueue_unobserved_update(&packet, None);
    }
    assert!(queue.is_empty());
    client.enqueue_unobserved_update(&packet, Some(&packet));
    let OutgoingPacket::Data {
        group: PacketGroup::Batch { bytes: data, .. },
        reserved,
        ..
    } = queue.try_recv().unwrap()
    else {
        panic!("Expected a full batch");
    };
    assert_eq!(data.len(), MAX_BATCH_BYTES);
    assert_eq!(reserved, MAX_BATCH_BYTES / packed * packet.len());
    assert!(queue.is_empty());
    client.finish_packet_batch();
    let OutgoingPacket::Data {
        group: PacketGroup::Batch { bytes: pair, .. },
        reserved,
        ..
    } = queue.try_recv().unwrap()
    else {
        panic!("Expected a movement and its head rotation");
    };
    assert_eq!(pair.len(), 2 * packed);
    assert_eq!(reserved, 2 * packet.len());
    assert!(queue.is_empty());
}

#[tokio::test]
async fn last_region_wakes_the_writer_when_it_already_framed_the_tail() {
    let (mut client, _peer) = buffered_client();
    client.tick_packets.with_buffer(|b| b.holds = 2);
    assert!(!FlushRequest::IfNotSuspended.should_flush(false, &client.tick_packets));
    let mut queue = client.outgoing_packet_queue_recv.take().unwrap();
    client.finish_packet_batch();
    assert!(queue.is_empty());
    client.finish_packet_batch();
    assert!(matches!(queue.try_recv(), Ok(OutgoingPacket::Flush)));
    client.tick_packets.with_buffer(|b| b.holds = 1);
    client.finish_packet_batch();
    assert!(queue.is_empty());
}

#[tokio::test]
async fn an_idle_viewer_queues_both_turn_packets_before_waking_the_writer() {
    let (mut client, peer) = buffered_client();
    let body = Bytes::from(vec![5; MAX_BATCH_PACKET_LEN]);
    let head = Bytes::from_static(&[6, 7]);
    client.enqueue_unobserved_update(&body, Some(&head));
    assert_eq!(
        client.pending_bytes.load(Ordering::Acquire),
        body.len() + head.len()
    );
    assert_eq!(client.outgoing_packet_queue_recv.as_ref().unwrap().len(), 1);
    client.start_outgoing_packet_task();
    let mut reader = pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder::new(peer);
    tokio::time::timeout(Duration::from_secs(3), async {
        let first = reader.get_raw_packet().await.unwrap();
        assert_eq!(first.id, 5);
        assert_eq!(first.payload.as_ref(), &body[1..]);
        let second = reader.get_raw_packet().await.unwrap();
        assert_eq!(second.id, 6);
        assert_eq!(second.payload.as_ref(), &head[1..]);
    })
    .await
    .unwrap();
    assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
    client.close();
}

#[tokio::test(start_paused = true)]
async fn late_region_holds_implicit_flushes_but_keeps_barriers_and_deadlines() {
    let ctx = WriterCtx {
        close_token: CancellationToken::new(),
        tick_packets: Arc::default(),
        pending_bytes: Arc::default(),
        in_transform: Arc::default(),
        id: 0,
    };
    let mut state = FlushState::new();
    state.unflushed = true;
    ctx.tick_packets.with_buffer(|b| b.holds = 1);
    assert!(!state.should_flush_now(FlushRequest::IfNotSuspended, false, &ctx));
    assert!(state.should_flush_now(FlushRequest::Always, false, &ctx));
    assert!(state.should_flush_now(FlushRequest::IfNotSuspended, true, &ctx));
    tokio::time::advance(TICK_FLUSH_INTERVAL).await;
    assert!(state.should_flush_now(FlushRequest::IfNotSuspended, false, &ctx));
}

#[tokio::test]
async fn chunk_frames_are_shared_before_encryption_only_for_matching_payloads_and_compression()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
    use tokio::io::BufReader;

    let shared = Arc::new(ChunkFrame::default());
    let chunk = Bytes::from(vec![5; 8192]);
    let mut first = None;
    for (i, (level, threshold)) in [(2, 256), (2, 128), (1, 256), (2, 16384), (2, 256)]
        .into_iter()
        .enumerate()
    {
        let data = if i == 4 {
            Bytes::from(vec![6; 8192])
        } else {
            chunk.clone()
        };
        let (socket, peer) = tokio::io::duplex(32768);
        let key = [i as u8; 16];
        let mut writer = TCPNetworkEncoder::new(socket);
        writer.set_compression((threshold, level));
        writer.set_encryption(&key, &key)?;
        let packet = FramePacket {
            data: data.clone(),
            reserved: data.len(),
            group: PacketGroup::Chunk(shared.clone()),
            transform: None,
            completion: None,
            chunk_batch: None,
        };
        let (mut writer, batch, mut frame, err) =
            frame_batch_maybe_offload(writer, vec![packet]).await?;
        assert!(err.is_none());
        let saved = first.get_or_insert_with(|| batch[0].data.clone());
        assert_eq!(std::ptr::eq(saved.as_ref(), batch[0].data.as_ref()), i <= 1);
        writer.write_frame(&mut frame).await?;
        drop(writer);
        let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
        reader.set_compression(threshold);
        reader.set_encryption(&key, &key)?;
        let decoded = reader.get_raw_packet().await?;
        assert_eq!(decoded.id, i32::from(data[0]));
        assert_eq!(decoded.payload.as_ref(), &data[1..]);
    }
    Ok(())
}

#[tokio::test]
async fn a_packed_tick_end_flushes_before_the_next_tick_and_preserves_the_cipher()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;

    for threshold in [Some(256), Some(1), None] {
        let (mut client, _peer) = buffered_client();
        let rx = client.outgoing_packet_queue_recv.take().unwrap();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let mut encoder = TCPNetworkEncoder::new(tokio::io::BufWriter::new(RecordingWriter {
            writes: writes.clone(),
            flushes: flushes.clone(),
        }));
        let key = [7; 16];
        encoder.set_encryption(&key, &key)?;
        if let Some(min) = threshold {
            encoder.set_compression((min, 4));
        }

        client.suspend_flushing();
        assert!(client.try_enqueue_raw_packet_direct(5, &[1]));
        assert!(client.try_enqueue_raw_packet_direct(6, &[2]));
        client.resume_flushing();
        client.suspend_flushing();
        let (tx, written) = oneshot::channel();
        client.reserve_bytes(2).unwrap();
        assert!(client.queue_outgoing(OutgoingPacket::high_priority(
            Bytes::from_static(&[7, 3]),
            tx
        )));

        let task = tokio::spawn(run_outgoing_packet_writer(
            rx,
            encoder,
            client.close_token.clone(),
            client.tick_packets.clone(),
            client.pending_bytes.clone(),
            client.id,
            client.writer_in_transform.clone(),
        ));
        assert!(tokio::time::timeout(Duration::from_secs(3), written).await??);
        assert_eq!(flushes.load(Ordering::Acquire), 1);
        assert_eq!(client.tick_packets.barriers.load(Ordering::Acquire), 0);
        let before_close = writes.lock().unwrap().len();
        assert!(before_close > 0);
        client.close();
        tokio::time::timeout(Duration::from_secs(3), task).await??;
        assert_eq!(client.pending_bytes.load(Ordering::Acquire), 0);
        let bytes = writes.lock().unwrap().clone();
        assert!(bytes.len() > before_close);
        let mut reader = TCPNetworkDecoder::new(bytes.as_slice());
        reader.set_encryption(&key, &key)?;
        if let Some(min) = threshold {
            reader.set_compression(min);
        }
        for (id, payload) in [(5, 1), (6, 2), (7, 3)] {
            let packet = reader.get_raw_packet().await?;
            assert_eq!(packet.id, id);
            assert_eq!(packet.payload.as_ref(), &[payload]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn small_tick_packets_share_queue_entries_and_keep_their_wire_order() {
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
    let (mut client, peer) = buffered_client();
    client.suspend_flushing();
    for id in 0..=MAX_BATCH_PACKETS {
        assert!(client.try_enqueue_raw_packet_direct(5, &[id as u8]));
    }
    assert_eq!(client.outgoing_packet_queue_recv.as_ref().unwrap().len(), 1);
    assert_eq!(
        client.pending_bytes.load(Ordering::Acquire),
        2 * (MAX_BATCH_PACKETS + 1)
    );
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
        for id in (0..=MAX_BATCH_PACKETS).map(|i| i as u8).chain([129, 130]) {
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
    for id in 0..MAX_BATCH_PACKETS + 2 {
        assert!(client.try_enqueue_raw_packet_direct(5, &[id as u8]));
    }
    assert_eq!(client.outgoing_packet_queue_recv.as_ref().unwrap().len(), 2);
    client.start_outgoing_packet_task();
    let mut reader = TCPNetworkDecoder::new(peer);
    tokio::time::timeout(Duration::from_secs(3), async {
        for id in 0..MAX_BATCH_PACKETS + 2 {
            let packet = reader.get_raw_packet().await.unwrap();
            assert_eq!(packet.payload.as_ref(), &[id as u8]);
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

/// A closed gate blocks flushes and, unless `writes_pass` is set, writes.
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
    let packets = Arc::new(TickPackets::default());
    packets.flush_holds.store(holds, Ordering::Relaxed);
    packets
}

fn packet(n: u8) -> OutgoingPacket {
    OutgoingPacket::normal(Bytes::from(vec![n]))
}

async fn run_writer(
    rx: Receiver<OutgoingPacket>,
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
    rx: Receiver<OutgoingPacket>,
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
    rx: Receiver<OutgoingPacket>,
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending = Arc::new(AtomicUsize::new(3));

    tx.try_send(packet(1).with_transform(Some(transform(Some(&[9]), &[]))))
        .unwrap();
    tx.try_send(packet(2)).unwrap();
    tx.try_send(packet(3).with_transform(Some(transform(Some(&[7]), &[]))))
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

    assert_eq!(*writes.lock().unwrap(), vec![1, 9, 1, 2, 1, 7]);
    assert_eq!(pending.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn a_backlogged_writer_yields_before_the_tail_even_when_closing() {
    for closing in [false, true] {
        let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
        let (framed, first) = oneshot::channel();
        let (flushed, last) = oneshot::channel();
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pending = Arc::new(AtomicUsize::new(4096));
        let close = CancellationToken::new();
        tx.try_send(OutgoingPacket::high_priority(
            Bytes::from_static(&[0]),
            framed,
        ))
        .unwrap();
        for i in 1..4095 {
            tx.try_send(packet(i as u8)).unwrap();
        }
        tx.try_send(OutgoingPacket::flushed(Bytes::from_static(&[255]), flushed))
            .unwrap();
        drop(tx);
        if closing {
            close.cancel();
        }
        let mut writer = std::pin::pin!(run_outgoing_packet_writer(
            rx,
            TCPNetworkEncoder::new(RecordingWriter {
                writes: writes.clone(),
                flushes: Arc::default()
            }),
            close,
            tick_packets(1),
            pending.clone(),
            0,
            Arc::default(),
        ));
        tokio::select! {
            biased;
            () = &mut writer => panic!("writer drained the queue without yielding"),
            received = first => assert!(received.unwrap()),
        }
        assert!((1..4096).contains(&pending.load(Ordering::Acquire)));
        writer.await;
        assert!(last.await.unwrap());
        assert_eq!(pending.load(Ordering::Acquire), 0);
        let data = writes.lock().unwrap();
        assert_eq!(data.len(), 8192);
        for (i, packet) in data.as_chunks::<2>().0.iter().enumerate() {
            assert_eq!(packet, &[1, i as u8]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_packet_observer_waiting_for_a_client_reply_allows_the_prefix_to_flush() {
    let (mut client, _peer) = buffered_client();
    let rx = client.outgoing_packet_queue_recv.take().unwrap();
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    client.suspend_flushing();
    let (entered, waiting) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    assert!(client.try_enqueue_raw_packet_direct(1, &[]));
    client.reserve_bytes(1).unwrap();
    assert!(
        client.queue_outgoing(packet(2).with_transform(Some(Box::new(move |data| {
            Box::pin(async move {
                entered.send(()).unwrap();
                resume.await.unwrap();
                Transformed {
                    packet: Some(data),
                    extras: Vec::new(),
                }
            })
        }))))
    );
    let writer = tokio::spawn(run_outgoing_packet_writer(
        rx,
        TCPNetworkEncoder::new(tokio::io::BufWriter::new(RecordingWriter {
            writes: writes.clone(),
            flushes: Arc::default(),
        })),
        CancellationToken::new(),
        client.tick_packets.clone(),
        client.pending_bytes.clone(),
        0,
        Arc::default(),
    ));
    waiting.await.unwrap();
    tokio::time::advance(TICK_FLUSH_INTERVAL * 2).await;
    tokio::task::yield_now().await;
    assert!(writes.lock().unwrap().is_empty());
    // The next tick can suspend flushing before the writer handles the previous barrier.
    client.resume_flushing();
    client.suspend_flushing();
    tokio::time::advance(TICK_FLUSH_INTERVAL * 2).await;
    tokio::task::yield_now().await;
    assert_eq!(*writes.lock().unwrap(), [1, 1]);
    release.send(()).unwrap();
    drop(client);
    writer.await.unwrap();
    assert_eq!(*writes.lock().unwrap(), [1, 1, 1, 2]);
}

#[tokio::test(start_paused = true)]
async fn a_stalled_transform_leaves_the_completed_prefix_ready_to_flush() {
    for (explicit_flush, close_while_stalled) in [(true, false), (false, false), (false, true)] {
        let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let close = CancellationToken::new();
        let in_transform = Arc::new(AtomicBool::new(false));
        let (framed_tx, mut framed_rx) = oneshot::channel();
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();

        tx.try_send(
            OutgoingPacket::high_priority(Bytes::from_static(&[1]), framed_tx)
                .with_transform(Some(transform(Some(&[1]), &[&[5]]))),
        )
        .unwrap();
        let mut flushed = if explicit_flush {
            let (flushed_tx, flushed_rx) = oneshot::channel();
            tx.try_send(OutgoingPacket::flushed(
                Bytes::from_static(&[2]),
                flushed_tx,
            ))
            .unwrap();
            Some(flushed_rx)
        } else {
            tx.try_send(packet(2)).unwrap();
            None
        };
        tx.try_send(packet(3).with_transform(Some(Box::new(move |data| {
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
        tx.try_send(OutgoingPacket::Flush).unwrap();
        tx.try_send(packet(4)).unwrap();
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending = Arc::new(AtomicUsize::new(3));
    let (done_tx, done_rx) = oneshot::channel();

    tx.try_send(packet(1)).unwrap();
    let cancelled = transform(None, &[]);
    tx.try_send(
        OutgoingPacket::flushed(Bytes::from_static(&[2]), done_tx).with_transform(Some(cancelled)),
    )
    .unwrap();
    tx.try_send(packet(3)).unwrap();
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
        let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let pending = Arc::new(AtomicUsize::new(4));
        let start = Arc::new(ChunkBatch::new(false));
        let (chunk_tx, chunk_rx) = oneshot::channel();
        let (end_tx, end_rx) = oneshot::channel();

        tx.try_send(
            packet(1)
                .with_transform(Some(transform(keep_start.then_some(&[1]), &[&[5]])))
                .with_chunk_batch(ChunkBatchPacket::Start(start.clone())),
        )
        .unwrap();
        tx.try_send(OutgoingPacket::Flush).unwrap();
        tx.try_send(
            OutgoingPacket::high_priority(Bytes::from_static(&[2]), chunk_tx)
                .with_transform(Some(transform(Some(&[2]), &[&[6]])))
                .with_chunk_batch(ChunkBatchPacket::Chunk(start.clone())),
        )
        .unwrap();
        tx.try_send(
            OutgoingPacket::high_priority(Bytes::from_static(&[3]), end_tx)
                .with_chunk_batch(ChunkBatchPacket::End(start, 1)),
        )
        .unwrap();
        tx.try_send(packet(4)).unwrap();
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
        let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let batch = Arc::new(ChunkBatch::new(true));
        let end = serialize_packet(&CChunkBatchEnd::new(2), &CURRENT_MC_VERSION).unwrap();
        let pending = Arc::new(AtomicUsize::new(3 + end.len()));
        let expected_count = u8::from(keep_second_chunk);
        let end_id = CHUNK_BATCH_FINISHED.0 as u8;

        tx.try_send(packet(1)).unwrap();
        tx.try_send(
            packet(2)
                .with_transform(Some(transform(None, &[])))
                .with_chunk_batch(ChunkBatchPacket::Chunk(batch.clone())),
        )
        .unwrap();
        tx.try_send(OutgoingPacket::Flush).unwrap();
        tx.try_send(
            packet(3)
                .with_transform(Some(transform(keep_second_chunk.then_some(&[3]), &[])))
                .with_chunk_batch(ChunkBatchPacket::Chunk(batch.clone())),
        )
        .unwrap();
        tx.try_send(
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending = Arc::new(AtomicUsize::new(3));

    tx.try_send(packet(1).with_transform(Some(transform(Some(&[1]), &[&[5]]))))
        .unwrap();
    tx.try_send(packet(2).with_transform(Some(transform(None, &[&[6]]))))
        .unwrap();
    tx.try_send(packet(3)).unwrap();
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending = Arc::new(AtomicUsize::new(MAX_PENDING_BYTES - 1));
    let close = CancellationToken::new();
    // The two payloads leave room for only one delimiter.
    tx.try_send(OutgoingPacket::Data {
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending = Arc::new(AtomicUsize::new(MAX_PENDING_BYTES));
    let close = CancellationToken::new();
    let (done_tx, done_rx) = oneshot::channel();

    tx.try_send(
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending = Arc::new(AtomicUsize::new(MAX_PENDING_BYTES));
    let close = CancellationToken::new();
    let (done_tx, done_rx) = oneshot::channel();

    tx.try_send(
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending = Arc::new(AtomicUsize::new(1));

    tx.try_send(packet(1).with_transform(Some(transform(Some(&[1, 2, 3]), &[]))))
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let in_transform = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();

    // `send_and_wait` checks for reentry before the writer can start the packet's transform.
    let reentrant = in_transform.load(Ordering::Acquire);
    let (done_tx, done_rx) = oneshot::channel();
    tx.try_send(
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
    // The writer cannot complete a send from inside its own callback until the callback returns.
    let written = tokio::time::timeout(Duration::from_secs(1), wait_for_write(true, done_rx))
        .await
        .expect("must not wait on the writer");
    assert_eq!(written, Ok(true));
}

#[tokio::test]
async fn writer_flags_a_running_transform() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let in_transform = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(AtomicBool::new(false));

    let (flag, seen_in) = (in_transform.clone(), seen.clone());
    tx.try_send(packet(1).with_transform(Some(Box::new(move |_| {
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let suspend = tick_packets(0);
    let close = CancellationToken::new();

    let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

    for i in 0..200u8 {
        tx.try_send(packet(i)).unwrap();
    }
    tx.try_send(OutgoingPacket::Flush).unwrap();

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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let suspend = tick_packets(0);
    let close = CancellationToken::new();

    let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

    tx.try_send(packet(1)).unwrap();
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let suspend = tick_packets(1);
    let close = CancellationToken::new();

    let writer = spawn_writer(rx, writes, flushes.clone(), suspend.clone(), close.clone());

    tx.try_send(packet(1)).unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        flushes.load(Ordering::SeqCst),
        0,
        "mid-tick 50ms timer must not flush while suspendFlushing is set"
    );

    suspend.flush_holds.store(0, Ordering::Release);
    tx.try_send(OutgoingPacket::Flush).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(flushes.load(Ordering::SeqCst), 1);

    drop(tx);
    close.cancel();
    writer.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn send_packet_now_does_not_flush_while_suspended() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let suspend = tick_packets(1);
    let close = CancellationToken::new();

    let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

    tx.try_send(packet(1)).unwrap();
    let (done_tx, done_rx) = oneshot::channel();
    tx.try_send(OutgoingPacket::high_priority(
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

    tx.try_send(OutgoingPacket::Flush).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(flushes.load(Ordering::SeqCst), 1);

    drop(tx);
    close.cancel();
    writer.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn send_packet_now_completes_before_the_tcp_flush() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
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
    tx.try_send(OutgoingPacket::high_priority(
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

    writer.abort();
}

#[tokio::test(start_paused = true)]
async fn disconnect_completes_only_after_the_tcp_flush() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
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
    tx.try_send(OutgoingPacket::flushed(Bytes::from_static(&[1]), done_tx))
        .unwrap();

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(flush_polls.load(Ordering::SeqCst), 1, "flush attempted");
    assert!(
        matches!(done_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
        "disconnect completion must wait for the stalled TCP flush"
    );

    close.cancel();
    writer.abort();
    let _ = writer.await;
    assert!(done_rx.await.is_err(), "failed flush drops the completion");
}

#[tokio::test(start_paused = true)]
async fn close_during_stalled_flush_still_sends_the_disconnect() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = SocketGate::stalled_flush();
    let close = CancellationToken::new();
    let writer = spawn_gated_writer(rx, writes.clone(), gate.clone(), close.clone());

    tx.try_send(packet(1)).unwrap();
    tx.try_send(OutgoingPacket::Flush).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    tx.try_send(packet(0xDC)).unwrap();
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

#[tokio::test(start_paused = true)]
async fn close_during_stalled_write_finishes_the_frame() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = SocketGate::stalled_write();
    let close = CancellationToken::new();
    let writer = spawn_gated_writer(rx, writes.clone(), gate.clone(), close.clone());

    tx.try_send(packet(1)).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    tx.try_send(packet(0xDC)).unwrap();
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

#[tokio::test(start_paused = true)]
async fn close_bounds_a_stalled_write() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let close = CancellationToken::new();
    let writer = spawn_gated_writer(rx, writes, SocketGate::stalled_write(), close.clone());

    tx.try_send(packet(1)).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    close.cancel();

    tokio::time::timeout(DISCONNECT_FLUSH_TIMEOUT + Duration::from_secs(1), writer)
        .await
        .expect("stalled write must give up at DISCONNECT_FLUSH_TIMEOUT")
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn close_writes_and_flushes_the_queued_disconnect() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let suspend = tick_packets(1);
    let close = CancellationToken::new();

    let writer = spawn_writer(rx, writes.clone(), flushes.clone(), suspend, close.clone());
    tokio::time::sleep(Duration::from_millis(10)).await;

    tx.try_send(packet(0xDC)).unwrap();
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

#[tokio::test(start_paused = true)]
async fn close_before_start_still_drains_the_queue() {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let close = CancellationToken::new();

    for i in 1..=3 {
        tx.try_send(packet(i)).unwrap();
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

    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let suspend = tick_packets(1);
    let close = CancellationToken::new();

    let writer = spawn_writer(rx, writes.clone(), flushes, suspend, close.clone());

    tx.try_send(packet(TICK)).unwrap();
    let (done_tx, done_rx) = oneshot::channel();
    tx.try_send(OutgoingPacket::high_priority(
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
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_PENDING_COMMANDS);
    let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let flushes = Arc::new(AtomicUsize::new(0));
    let suspend = tick_packets(1);
    let close = CancellationToken::new();

    let writer = spawn_writer(rx, writes, flushes.clone(), suspend, close.clone());

    tx.try_send(packet(1)).unwrap();
    tx.try_send(OutgoingPacket::Flush).unwrap();
    tx.try_send(packet(2)).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        flushes.load(Ordering::SeqCst),
        1,
        "Flush must not pull the next tick's packets into this TCP flush"
    );

    tx.try_send(OutgoingPacket::Flush).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(flushes.load(Ordering::SeqCst), 2);

    drop(tx);
    close.cancel();
    writer.await.unwrap();
}
