use super::*;
use crate::entity::ai::test_support::{
    java_sound_recipient, read_java_packets_through_marker, server,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_protocol::{
    RawPacket,
    java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder},
};
use tokio::io::{BufReader, DuplexStream};

type Reader = TCPNetworkDecoder<BufReader<DuplexStream>>;
type Error = Box<dyn std::error::Error>;

async fn packets(viewer: &Player, reader: &mut Reader) -> Result<Vec<RawPacket>, Error> {
    let client = viewer.client.java().ok_or("Expected a Java viewer")?;
    assert!(client.try_send_packet(&CKeepAlive::new(71)));
    read_java_packets_through_marker(reader, CURRENT_MC_VERSION, 71).await
}

fn assert_packet<P: ClientPacket>(actual: &RawPacket, expected: &P) -> Result<(), Error> {
    let mut payload = Vec::new();
    expected.write_packet_data(&mut payload, &CURRENT_MC_VERSION)?;
    assert_eq!(actual.id, P::to_id(CURRENT_MC_VERSION));
    assert_eq!(actual.payload.as_ref(), payload.as_slice());
    Ok(())
}

fn track(world: &World, player: &Arc<Player>) -> Result<Arc<TrackedEntity>, Error> {
    world
        .entity_tracker
        .add_entity(&(player.clone() as Arc<dyn EntityBase>), world);
    world
        .entity_tracker
        .get_tracked_entity(player.entity_id())
        .ok_or_else(|| "Missing player tracker".into())
}

#[tokio::test]
async fn slow_viewer_gets_the_final_position_before_relative_moves_resume() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Moving")?;
    let (slow, slow_peer) = java_sound_recipient(&server, &world, "Slow")?;
    let (fast, fast_peer) = java_sound_recipient(&server, &world, "Fast")?;
    let mut slow_reader = TCPNetworkDecoder::new(BufReader::new(slow_peer));
    let mut fast_reader = TCPNetworkDecoder::new(BufReader::new(fast_peer));
    let entity = actor.get_entity();
    let origin = Vector3::new(2.0, 64.0, 2.0);
    entity.set_pos(origin);
    let tracked = track(&world, &actor)?;
    tracked.add_pairing(&slow);
    tracked.add_pairing(&fast);
    packets(&slow, &mut slow_reader).await?;
    packets(&fast, &mut fast_reader).await?;

    // Reserve bytes without racing the writer to fill a socket.
    let pending = &slow
        .client
        .java()
        .ok_or("Expected a Java viewer")?
        .pending_bytes;
    pending.fetch_add(64 * 1024, Relaxed);
    let id = VarInt(actor.entity_id());
    let step = Vector3::new(4096, 0, 0);
    let movement = CUpdateEntityPosRot::new(id, step, 64, 16, true);
    let head = CHeadRot::new(id, 96);
    let middle = Vector3::new(3.0, 64.0, 2.0);
    entity.set_pos(middle);
    entity.set_rotation(90.0, 22.5);
    entity.head_yaw.store(135.0);
    entity.on_ground.store(true, Relaxed);
    tracked.send_player_move(&world, &movement, Some(&head));

    pending.fetch_sub(32 * 1024, Relaxed);
    let relative = CUpdateEntityPos::new(id, step, true);
    entity.set_pos(Vector3::new(4.0, 64.0, 2.0));
    tracked.send_player_move(&world, &relative, None);
    tracked.flush_player_moves(&world);
    assert!(packets(&slow, &mut slow_reader).await?.is_empty());
    let immediate = packets(&fast, &mut fast_reader).await?;
    assert_eq!(immediate.len(), 3);
    assert_packet(&immediate[0], &movement)?;
    assert_packet(&immediate[1], &head)?;
    assert_packet(&immediate[2], &relative)?;

    // A teleport can change the actor's position after their last input.
    let destination = Vector3::new(42.0, 70.0, -8.0);
    entity.set_pos(destination);
    pending.fetch_sub(16 * 1024, Relaxed);
    tracked.flush_player_moves(&world);
    tracked.flush_player_moves(&world);
    let recovered = packets(&slow, &mut slow_reader).await?;
    assert_eq!(recovered.len(), 1);
    assert_packet(
        &recovered[0],
        &CEntityPositionSync::new(id, destination, Vector3::default(), 90.0, 22.5, 135.0, true),
    )?;
    assert!(packets(&fast, &mut fast_reader).await?.is_empty());

    pending.fetch_sub(16 * 1024, Relaxed);
    entity.set_pos(Vector3::new(43.0, 70.0, -8.0));
    tracked.send_player_move(&world, &relative, None);
    let resumed = packets(&slow, &mut slow_reader).await?;
    assert_eq!(resumed.len(), 1);
    assert_packet(&resumed[0], &relative)?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn rejoining_tracking_discards_the_previous_pairings_deferred_move() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Moving")?;
    let (viewer, peer) = java_sound_recipient(&server, &world, "Returning")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let tracked = track(&world, &actor)?;
    tracked.add_pairing(&viewer);
    packets(&viewer, &mut reader).await?;

    let pending = &viewer
        .client
        .java()
        .ok_or("Expected a Java viewer")?
        .pending_bytes;
    pending.fetch_add(64 * 1024, Relaxed);
    let step = Vector3::new(1.0, 0.0, 0.0);
    let start = actor.get_entity().pos.load();
    let movement =
        CUpdateEntityPos::new(VarInt(actor.entity_id()), Vector3::new(4096, 0, 0), false);
    actor.get_entity().set_pos(start + step);
    tracked.send_player_move(&world, &movement, None);
    assert!(packets(&viewer, &mut reader).await?.is_empty());

    tracked.remove_player(&viewer);
    tracked.add_pairing(&viewer);
    packets(&viewer, &mut reader).await?;
    pending.fetch_sub(64 * 1024, Relaxed);
    tracked.flush_player_moves(&world);
    actor.get_entity().set_pos(start + step + step);
    tracked.send_player_move(&world, &movement, None);
    let resumed = packets(&viewer, &mut reader).await?;
    assert_eq!(resumed.len(), 1);
    assert_packet(&resumed[0], &movement)?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_recovery_must_succeed_before_the_next_delta() -> Result<(), Error> {
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;

    struct Observer(AtomicU32);

    impl EventRwHandler<PacketSentEvent> for Observer {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CEntityPositionSync::to_id(CURRENT_MC_VERSION) {
                    event.cancelled = self.0.fetch_add(1, Relaxed) == 0;
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Moving")?;
    let (viewer, peer) = java_sound_recipient(&server, &world, "Observed")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let entity = actor.get_entity();
    entity.set_pos(Vector3::new(1.0, 64.0, 2.0));
    entity.set_rotation(0.0, 0.0);
    entity.on_ground.store(true, Relaxed);
    let tracked = track(&world, &actor)?;
    tracked.add_pairing(&viewer);
    packets(&viewer, &mut reader).await?;

    let pending = &viewer
        .client
        .java()
        .ok_or("Expected a Java viewer")?
        .pending_bytes;
    pending.fetch_add(64 * 1024, Relaxed);
    let id = VarInt(actor.entity_id());
    let movement = CUpdateEntityPos::new(id, Vector3::new(4096, 0, 0), true);
    entity.set_pos(Vector3::new(2.0, 64.0, 2.0));
    tracked.send_player_move(&world, &movement, None);
    let observer = Arc::new(Observer(AtomicU32::new(0)));
    server
        .plugin_manager
        .register_blocking(observer.clone(), EventPriority::Normal, None);
    entity.set_rotation(90.0, 0.0);
    entity.head_yaw.store(90.0);
    tracked.send_player_move(
        &world,
        &CUpdateEntityRot::new(id, 64, 0, true),
        Some(&CHeadRot::new(id, 64)),
    );
    tracked.flush_player_moves(&world);
    assert!(packets(&viewer, &mut reader).await?.is_empty());
    tracked.flush_player_moves(&world);
    assert!(packets(&viewer, &mut reader).await?.is_empty());
    assert_eq!(observer.0.load(Relaxed), 1);

    let target = Vector3::new(3.0, 64.0, 2.0);
    entity.set_pos(target);
    tracked.send_player_move(&world, &movement, None);
    tracked.flush_player_moves(&world);
    let sent = packets(&viewer, &mut reader).await?;
    assert_eq!(sent.len(), 1);
    assert_packet(
        &sent[0],
        &CEntityPositionSync::new(id, target, Vector3::default(), 90.0, 0.0, 90.0, true),
    )?;
    assert_eq!(observer.0.load(Relaxed), 2);
    tracked.flush_player_moves(&world);
    entity.set_pos(Vector3::new(4.0, 64.0, 2.0));
    tracked.send_player_move(&world, &movement, None);
    let sent = packets(&viewer, &mut reader).await?;
    assert_eq!(sent.len(), 1);
    assert_packet(&sent[0], &movement)?;
    pending.fetch_sub(64 * 1024, Relaxed);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn coalesced_player_move_batches_and_skips_viewers_paired_after_snapshot() -> Result<(), Error>
{
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Coalesced")?;
    let (viewer, viewer_peer) = java_sound_recipient(&server, &world, "Existing")?;
    let mut viewer_reader = TCPNetworkDecoder::new(BufReader::new(viewer_peer));
    let entity = actor.get_entity();
    entity.set_pos(Vector3::new(10.0, 64.0, 10.0));
    entity.set_rotation(0.0, 0.0);
    entity.head_yaw.store(0.0);
    entity.on_ground.store(true, Relaxed);
    let tracked = track(&world, &actor)?;
    tracked.add_pairing(&viewer);
    packets(&viewer, &mut viewer_reader).await?;

    // Multiple moves before flush coalesce into one relative delta.
    entity.set_pos(Vector3::new(10.5, 64.0, 10.0));
    tracked.mark_player_move_dirty();
    entity.set_pos(Vector3::new(11.0, 64.0, 10.0));
    tracked.mark_player_move_dirty();

    // Simulate a late viewer pairing after `take_pending_player_move_encoded` published the
    // new baseline (`X=11`): `spawn_move_seq` must prevent double-applying the `+1` delta.
    let pending = tracked
        .take_pending_player_move_encoded(&world)
        .ok_or("Expected encoded move")?;
    let seq = pending.seq;
    let (first, second) = pending.java.ok_or("Expected Java move bytes")?;
    let (late_viewer, late_peer) = java_sound_recipient(&server, &world, "Late")?;
    let mut late_reader = TCPNetworkDecoder::new(BufReader::new(late_peer));
    tracked.add_pairing(&late_viewer);
    // Drain initial spawn packets for `late_viewer`.
    let spawn_packets = packets(&late_viewer, &mut late_reader).await?;
    assert!(!spawn_packets.is_empty());

    tracked.send_encoded_player_move(&world, Some(seq), &first, second.as_ref());

    let existing_sent = packets(&viewer, &mut viewer_reader).await?;
    assert_eq!(existing_sent.len(), 1);
    assert_packet(
        &existing_sent[0],
        &CUpdateEntityPos::new(VarInt(actor.entity_id()), Vector3::new(4096, 0, 0), true),
    )?;
    // `late_viewer` already spawned at `X=11` (`spawn_move_seq == seq`) and must not get `+1`.
    assert!(packets(&late_viewer, &mut late_reader).await?.is_empty());

    // Also exercise the `>= 16` player batched path in `EntityTracker::update_tracked`.
    let mut extra_players = vec![actor.clone(), viewer.clone(), late_viewer.clone()];
    for i in 0..14 {
        let (p, _peer) = java_sound_recipient(&server, &world, &format!("Crowd{i}"))?;
        extra_players.push(p);
    }
    entity.set_pos(Vector3::new(12.0, 64.0, 10.0));
    tracked.mark_player_move_dirty();
    EntityTracker::update_tracked(
        &world,
        std::slice::from_ref(&tracked),
        &extra_players,
        false,
    );
    let batched_existing = packets(&viewer, &mut viewer_reader).await?;
    let batched_late = packets(&late_viewer, &mut late_reader).await?;
    assert_eq!(batched_existing.len(), 1);
    assert_eq!(batched_late.len(), 1);
    assert_packet(
        &batched_existing[0],
        &CUpdateEntityPos::new(VarInt(actor.entity_id()), Vector3::new(4096, 0, 0), true),
    )?;
    assert_packet(
        &batched_late[0],
        &CUpdateEntityPos::new(VarInt(actor.entity_id()), Vector3::new(4096, 0, 0), true),
    )?;

    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn same_world_teleport_sends_one_sync_and_confirm_rotation_updates_tracker()
-> Result<(), Error> {
    use crate::plugin::api::events::player::player_teleport::TeleportCause;
    use pumpkin_protocol::java::server::play::SConfirmTeleport;

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _actor_peer) = java_sound_recipient(&server, &world, "Teleporter")?;
    let (viewer, viewer_peer) = java_sound_recipient(&server, &world, "Watcher")?;
    let mut viewer_reader = TCPNetworkDecoder::new(BufReader::new(viewer_peer));
    let entity = actor.get_entity();
    entity.set_pos(Vector3::new(2.0, 64.0, 2.0));
    entity.set_rotation(0.0, 0.0);
    entity.on_ground.store(true, Relaxed);
    let tracked = track(&world, &actor)?;
    tracked.add_pairing(&viewer);
    viewer
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            Vector2::new(0, 0),
            std::num::NonZeroU8::new(4).ok_or("view distance is non-zero")?,
        ));
    packets(&viewer, &mut viewer_reader).await?;

    // Same-world teleport must emit a single position sync (plus `CHeadRot` when head yaw
    // changed), not a duplicate move from `send_committed_teleport`.
    let dest = Vector3::new(5.0, 64.0, 2.0);
    actor.teleport_with_cause(
        dest,
        Some(90.0),
        Some(15.0),
        world.clone(),
        TeleportCause::Command,
    );
    let sent = packets(&viewer, &mut viewer_reader).await?;
    assert_eq!(sent.len(), 2);
    assert_packet(
        &sent[0],
        &CEntityPositionSync::new(
            VarInt(actor.entity_id()),
            dest,
            Vector3::default(),
            90.0,
            15.0,
            90.0,
            true,
        ),
    )?;
    assert_packet(
        &sent[1],
        &CHeadRot::new(VarInt(actor.entity_id()), pack_degrees(90.0)),
    )?;

    // A pure position teleport without rotation change emits only one `CEntityPositionSync`.
    let dest2 = Vector3::new(15.0, 64.0, 2.0);
    actor.teleport_with_cause(dest2, None, None, world.clone(), TeleportCause::Command);
    let sent2 = packets(&viewer, &mut viewer_reader).await?;
    assert_eq!(sent2.len(), 1);
    assert_packet(
        &sent2[0],
        &CEntityPositionSync::new(
            VarInt(actor.entity_id()),
            dest2,
            Vector3::default(),
            90.0,
            15.0,
            90.0,
            true,
        ),
    )?;

    // Confirming the teleport with a different client rotation must mark the tracker dirty
    // so the updated rotation is published and cached for future pairings.
    let teleport_id = actor.teleport_id_count.load(Relaxed);
    let actor_java = actor.client.java().ok_or("Expected Java actor")?;
    actor_java.handle_confirm_teleport(
        &actor,
        &SConfirmTeleport {
            teleport_id: VarInt(teleport_id),
            position: dest2,
            yaw: 180.0,
            pitch: -10.0,
        },
    );
    tracked.send_pending_player_move(&world);
    let rot_packets = packets(&viewer, &mut viewer_reader).await?;
    assert!(!rot_packets.is_empty());
    assert_eq!(entity.last_sent_yaw.load(Relaxed), pack_degrees(-180.0));
    assert_eq!(entity.last_sent_pitch.load(Relaxed), pack_degrees(-10.0));
    assert_eq!(
        entity.last_sent_head_yaw.load(Relaxed),
        pack_degrees(-180.0)
    );

    server.shutdown().await;
    Ok(())
}
