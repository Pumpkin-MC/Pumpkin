use super::*;
use crate::entity::ai::test_support::{
    java_sound_recipient, read_java_packets_through_marker, server,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_protocol::{
    RawPacket,
    bedrock::client::set_time::CSetTime,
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
async fn a_departed_viewer_cannot_rejoin_tracking_from_a_stale_roster() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, _peer) = java_sound_recipient(&server, &world, "Departing")?;
    let (actor, _other) = java_sound_recipient(&server, &world, "Staying")?;
    viewer.get_entity().set_pos(Vector3::new(8., 64., 8.));
    actor.get_entity().set_pos(Vector3::new(8., 64., 8.));
    let center = Vector2::new(0, 0);
    viewer.watched_section.store(Cylindrical::new(
        center,
        std::num::NonZeroU8::new(3).unwrap(),
    ));
    viewer
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(center);
    let tracked = track(&world, &actor)?;
    let roster = world.players.load_full();
    assert!(tracked.is_seen_by(&viewer.gameprofile.id));
    assert!(world.take_player_out_for_credits(&viewer));
    assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
    tracked.update_players(&roster, &world);
    assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
    assert!(world.bring_back_from_credits(&viewer));
    tracked.update_players(&world.players.load(), &world);
    assert!(tracked.is_seen_by(&viewer.gameprofile.id));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn overflow_cannot_reenter_the_tracker_while_it_is_locked() -> Result<(), Error> {
    use std::task::{Context, Wake, Waker};
    struct Check(Arc<TrackedEntity>, AtomicBool);
    impl Wake for Check {
        fn wake(self: Arc<Self>) {
            self.1.store(
                self.0.seen_by.try_write().is_ok()
                    && self
                        .0
                        .entity
                        .get_entity()
                        .tracking_pairing_lock
                        .try_lock()
                        .is_ok(),
                Ordering::Release,
            );
        }
    }
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _actor_peer) = java_sound_recipient(&server, &world, "Speaker")?;
    let tracked = track(&world, &actor)?;
    for (name, remove) in [("Moving", false), ("Removing", true)] {
        let (viewer, _peer) = java_sound_recipient(&server, &world, name)?;
        tracked
            .insert_viewer(&viewer)
            .ok_or("Expected a new viewer")?;
        let client = viewer.client.java().ok_or("Expected a Java client")?;
        let check = Arc::new(Check(tracked.clone(), AtomicBool::new(false)));
        let waker = Waker::from(check.clone());
        let mut close = std::pin::pin!(client.await_close_interrupt());
        assert!(
            close
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        client
            .pending_bytes
            .store(crate::net::MAX_PENDING_BYTES, Ordering::Release);
        if remove {
            tracked.remove_player(&viewer);
        } else {
            tracked.send_to_tracking_players(
                &CEntityVelocity::new(actor.entity_id().into(), Vector3::default()),
                &world,
            );
        }
        assert!(client.is_closed());
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client.await_close_interrupt(),
        )
        .await?;
        assert!(check.1.load(Ordering::Acquire), "removing {remove}");
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn departure_removes_the_actor_once_from_each_paired_client() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, peer) = java_sound_recipient(&server, &world, "Local")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let (other, peer) = java_sound_recipient(&server, &world, "Far")?;
    let mut far = TCPNetworkDecoder::new(BufReader::new(peer));
    for credits in [false, true] {
        let (actor, _peer) = java_sound_recipient(&server, &world, "Leaving")?;
        let tracked = track(&world, &actor)?;
        tracked.add_pairing(&viewer);
        packets(&viewer, &mut reader).await?;
        packets(&other, &mut far).await?;
        if credits {
            assert!(world.take_player_out_for_credits(&actor));
        } else {
            assert!(world.remove_player(&actor, false).await.is_some());
        }
        let removal = |packet: &&RawPacket| packet.id == CRemoveEntities::to_id(CURRENT_MC_VERSION);
        let received = packets(&viewer, &mut reader).await?;
        let removed: Vec<_> = received.iter().filter(removal).collect();
        assert_eq!(removed.len(), 1);
        assert_packet(
            removed[0],
            &CRemoveEntities::new(&[actor.entity_id().into()]),
        )?;
        assert_eq!(
            packets(&other, &mut far)
                .await?
                .iter()
                .filter(removal)
                .count(),
            0
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn players_receive_only_the_other_dirty_velocities_in_tick_order() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut viewers = Vec::new();
    for i in 0..crate::world::player_search::MIN_PLAYERS_TO_SORT {
        let (player, peer) = java_sound_recipient(&server, &world, &format!("P{i}"))?;
        viewers.push((player, TCPNetworkDecoder::new(BufReader::new(peer))));
    }
    let players: Vec<_> = viewers
        .iter()
        .rev()
        .map(|(player, _)| player.clone())
        .collect();
    let mut actors = Vec::new();
    for (index, actor) in players.iter().enumerate() {
        let tracked = track(&world, actor)?;
        for player in &players {
            if !Arc::ptr_eq(actor, player) {
                tracked.insert_viewer(player).ok_or("Missing pairing")?;
            }
        }
        let entity = actor.get_entity();
        entity
            .velocity
            .store(Vector3::new(0.25, index as f64 * 0.01, 0.5));
        entity.velocity_dirty.store(index % 3 != 0, Relaxed);
        actors.push(tracked);
    }
    let batch = world.packet_batch(players.iter().map(AsRef::as_ref));
    let (distant, peer) = java_sound_recipient(&server, &world, "Elsewhere")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let region = coverage::roster(&world, &actors);
    assert_eq!(region.len(), players.len());
    assert!(!TrackingBatch::viewer_ids(&world, &actors).contains(&distant.entity_id()));
    let cached = coverage::roster(&world, &actors);
    assert!(Arc::ptr_eq(&cached, &coverage::roster(&world, &actors)));
    for player in &players {
        player.send_velocity_changes();
    }
    drop(batch);
    assert!(packets(&distant, &mut reader).await?.is_empty());

    for (viewer, reader) in &mut viewers {
        let received = packets(viewer, reader).await?;
        let mut sent = received.iter();
        for (i, actor) in players.iter().enumerate() {
            if i % 3 != 0 && !Arc::ptr_eq(viewer, actor) {
                let velocity = actor.get_entity().velocity.load();
                assert_packet(
                    sent.next().ok_or("Missing velocity")?,
                    &CEntityVelocity::new(actor.entity_id().into(), velocity),
                )?;
            }
        }
        assert!(sent.next().is_none());
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_shared_view_requires_current_pairings_and_every_viewer_in_range() -> Result<(), Error> {
    use super::coverage::ViewBounds;
    use std::num::NonZeroU8;
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut peers = Vec::new();
    for n in 0..crate::world::player_search::MIN_PLAYERS_TO_SORT {
        let (player, peer) = java_sound_recipient(&server, &world, &format!("Viewer{n}"))?;
        player.get_entity().set_pos(Vector3::new(0., 64., 0.));
        player.watched_section.store(Cylindrical::new(
            Vector2::new(0, 0),
            NonZeroU8::new(3).unwrap(),
        ));
        peers.push(peer);
    }
    let roster = world.players.load_full();
    let actor = &roster[0];
    let viewer = &roster[1];
    let track_all = |actor: &Arc<Player>| {
        let tracked = Arc::new(TrackedEntity::new(actor.clone(), 64, 1, false));
        for player in roster.iter() {
            if !Arc::ptr_eq(player, actor) {
                assert!(tracked.insert_viewer(player).is_some());
            }
        }
        tracked
    };
    let first = track_all(actor);
    let second = track_all(viewer);
    let ids = TrackingBatch::viewer_ids(&world, std::slice::from_ref(&first));
    assert_eq!(ids.len(), roster.len() - 1);
    assert!(!ids.contains(&actor.entity_id()));
    assert_eq!(
        TrackingBatch::viewer_ids(&world, &[first.clone(), second]).len(),
        roster.len()
    );

    let mut snapshots: Vec<_> = roster.iter().map(PlayerViewSnapshot::new).collect();
    let includes = |views: &[PlayerViewSnapshot<'_>]| {
        ViewBounds::new(&roster, views).is_some_and(|b| b.includes(&first))
    };
    assert!(includes(&snapshots));
    snapshots.reverse();
    assert!(includes(&snapshots));
    let outside = snapshots[0];
    snapshots[0] = snapshots[1];
    assert!(!includes(&snapshots));
    snapshots[0] = outside;
    snapshots[0].view_distance = 3;
    snapshots[0].pos.x = 48.;
    assert!(includes(&snapshots));
    snapshots[0].pos.x = 48.0f64.next_up();
    assert!(!includes(&snapshots));
    snapshots[0] = outside;
    snapshots[0].watched.center.x = 5;
    assert!(!includes(&snapshots));
    snapshots[0] = outside;
    actor.gamemode.store(GameMode::Spectator);
    assert!(!includes(&snapshots));
    actor.gamemode.store(GameMode::Survival);
    assert!(includes(&snapshots));
    first.forget_player(viewer);
    assert!(!includes(&snapshots));
    assert!(first.insert_viewer(viewer).is_some());
    assert!(includes(&snapshots));
    let replacement = Arc::new(Player::new(
        viewer.client.clone(),
        viewer.gameprofile.clone(),
        viewer.config.load_full().as_ref().clone(),
        &world,
        GameMode::Survival,
    ));
    let mut next = roster.as_ref().clone();
    next[1] = replacement;
    assert!(
        !first
            .seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .covers(&Arc::new(next), actor.entity_id())
    );
    visibility::PlayerViews::new(
        &visibility::ViewerSlots::new(&world),
        &snapshots,
        ViewBounds::new(&roster, &snapshots).as_ref(),
    )
    .update(&first, true);
    assert!(!first.is_seen_by(&viewer.gameprofile.id));
    drop(peers);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn login_does_not_repeat_a_move_included_in_the_spawn_position() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Moving")?;
    let (viewer, peer) = java_sound_recipient(&server, &world, "Joining")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let center = Vector2::new(0, 0);
    let start = Vector3::new(8., 64., 8.);
    actor.get_entity().set_pos(start);
    viewer.get_entity().set_pos(start);
    viewer.watched_section.store(Cylindrical::new(
        center,
        std::num::NonZeroU8::new(3).unwrap(),
    ));
    world
        .level
        .loaded_chunks
        .insert(center, pumpkin_world::chunk::ChunkData::empty_sync(0, 0));
    world.level.maintain_regions_for([center]).await?;
    let tracked = track(&world, &actor)?;
    viewer
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(center);

    let route = world.regions().region_at(center).ok_or("Missing region")?;
    let owner = world.regions().owner(route)?;
    let turn = owner.begin(route).await?;
    // The entity moves before viewers receive the delta.
    actor.get_entity().set_pos(Vector3::new(9., 64., 8.));
    let mut pairing = std::pin::pin!(world.pair_login_chunk(&viewer, center));
    assert!(futures::poll!(&mut pairing).is_pending());
    assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
    tracked.mark_player_move_dirty();
    tracked.send_pending_player_move(&world);
    drop(turn);

    assert!(tokio::time::timeout(std::time::Duration::from_secs(5), pairing).await?);
    let sent = packets(&viewer, &mut reader).await?;
    let mut spawn = actor.get_entity().create_spawn_packet();
    assert_eq!(spawn.position, Vector3::new(9., 64., 8.));
    spawn.data = actor.java_spawn_data();
    assert_packet(&sent[0], &spawn)?;
    assert!(
        sent.iter()
            .all(|p| p.id != CUpdateEntityPos::to_id(CURRENT_MC_VERSION))
    );
    server.shutdown().await;
    Ok(())
}

#[test]
fn skin_layers_use_one_byte_entry_for_both_tracked_data_aliases() {
    assert_eq!(spawn::skin(17, 0x5a).metadata.as_ref(), &[16, 0, 0x5a, 255]);
}

#[tokio::test]
async fn java_pairing_sends_one_skin_and_the_selected_item_with_armor() -> Result<(), Error> {
    use pumpkin_data::{data_component_impl::EquipmentSlot, item::Item, item_stack::ItemStack};

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Equipped")?;
    let (viewer, peer) = java_sound_recipient(&server, &world, "Watching")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let tracked = track(&world, &actor)?;
    let id = actor.entity_id();
    actor.get_entity().flags.store(0, Relaxed);
    actor.send_client_information();
    let metadata = actor
        .get_entity()
        .synched_data
        .get_non_default_values_for_version(&CURRENT_MC_VERSION)
        .ok_or("Missing skin and main arm")?;
    let held = ItemStack::new(1, &Item::IRON_SWORD);
    let helmet = ItemStack::new(1, &Item::IRON_HELMET);
    actor.inventory.set_selected_slot(3);
    actor.inventory.set_held_item(held.clone());
    {
        let mut gear = actor.inventory.entity_equipment.lock().unwrap();
        gear.put(&EquipmentSlot::HEAD, helmet.clone());
        gear.put(&EquipmentSlot::MAIN_HAND, helmet.clone())
    };
    tracked.add_pairing(&viewer);
    let sent = packets(&viewer, &mut reader).await?;
    let matching = |id| sent.iter().filter(move |p| p.id == id).collect::<Vec<_>>();
    let appearance = matching(CSetEntityMetadata::to_id(CURRENT_MC_VERSION));
    assert_eq!(appearance.len(), 1);
    assert_packet(appearance[0], &CSetEntityMetadata::new(id.into(), metadata))?;
    let equipment = matching(CSetEquipment::to_id(CURRENT_MC_VERSION));
    assert_eq!(equipment.len(), 1);
    assert_packet(
        equipment[0],
        &CSetEquipment::new(
            id.into(),
            vec![
                (EquipmentSlot::MAIN_HAND.discriminant(), held.into()),
                (EquipmentSlot::HEAD.discriminant(), helmet.into()),
            ],
        ),
    )?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn only_the_current_pairing_retries_busy_inventory_and_observers_can_cancel_it()
-> Result<(), Error> {
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    use pumpkin_data::{item::Item, item_stack::ItemStack};

    struct CancelEquipment(AtomicU32);

    impl EventRwHandler<PacketSentEvent> for CancelEquipment {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetEquipment::to_id(CURRENT_MC_VERSION) {
                    self.0.fetch_add(1, Relaxed);
                    event.cancelled = true;
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Equipped")?;
    let (viewer, peer) = java_sound_recipient(&server, &world, "Watching")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let tracked = track(&world, &actor)?;
    actor
        .inventory
        .set_held_item(ItemStack::new(1, &Item::IRON_SWORD));
    let observer = Arc::new(CancelEquipment(AtomicU32::new(0)));
    server
        .plugin_manager
        .register_blocking(observer.clone(), EventPriority::Normal, None);

    let main = actor.inventory.main_inventory.write().unwrap();
    tracked.add_pairing(&viewer);
    drop(main);
    tracked.forget_player(&viewer);
    tracked.flush_missing_pairing_snapshots();
    packets(&viewer, &mut reader).await?;
    assert_eq!(observer.0.load(Relaxed), 0);
    let gear = actor.inventory.entity_equipment.lock().unwrap();
    tracked.add_pairing(&viewer);
    drop(gear);
    packets(&viewer, &mut reader).await?;
    assert_eq!(observer.0.load(Relaxed), 0);
    tracked.flush_missing_pairing_snapshots();
    tracked.flush_missing_pairing_snapshots();
    assert!(packets(&viewer, &mut reader).await?.is_empty());
    assert_eq!(observer.0.load(Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn each_new_pairing_gets_the_players_current_spawn_and_appearance() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Tracked")?;
    let (viewer, peer) = java_sound_recipient(&server, &world, "Returning")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let tracked = track(&world, &actor)?;
    let entity = actor.get_entity();
    let id = actor.entity_id();
    entity.pos.store(Vector3::new(0.0, 64.0, 8.0));
    entity.velocity.store(Vector3::new(0.0, 0.0, 0.0));
    entity.head_yaw.store(0.0);
    entity.flags.store(0, Relaxed);
    for change in 0..10 {
        match change {
            0 | 1 => {}
            2 => entity.pos.store(Vector3::new(-0.0, 64.0, 8.0)),
            3 => entity.pos.store(Vector3::new(23.5, 64.0, 8.0)),
            4 => entity.yaw.store(45.0),
            5 => entity.pitch.store(-45.0),
            6 => entity.head_yaw.store(270.0),
            7 => {
                let mut config = actor.config.load_full().as_ref().clone();
                config.skin_parts ^= 0x5a;
                actor.config.store(Arc::new(config));
            }
            8 => entity.velocity.store(Vector3::new(0.2, -0.3, 0.1)),
            _ => entity.flags.store(0x20, Relaxed),
        }
        tracked.sync_sent_player_transform(entity);
        entity.last_sent_velocity.store(entity.velocity.load());
        tracked.add_pairing(&viewer);
        let sent = packets(&viewer, &mut reader).await?;
        let mut spawn = entity.create_spawn_packet();
        spawn.data = actor.java_spawn_data();
        assert_packet(&sent[0], &spawn)?;
        let mut next = 1;
        if let Some(flags) = actor.java_spawn_metadata(CURRENT_MC_VERSION) {
            assert_packet(&sent[next], &CSetEntityMetadata::new(id.into(), flags))?;
            next += 1;
        }
        assert_packet(
            &sent[next],
            &spawn::skin(id, actor.config.load().skin_parts),
        )?;
        let head = if change >= 6 { 192 } else { 0 };
        assert_packet(&sent[next + 1], &CHeadRot::new(id.into(), head))?;
        if change >= 8 {
            assert_packet(
                &sent[next + 2],
                &CEntityVelocity::new(id.into(), entity.velocity.load()),
            )?;
        }
        tracked.forget_player(&viewer);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn entering_view_inside_one_chunk_pairs_a_stationary_viewer_in_a_late_region()
-> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, _peer) = java_sound_recipient(&server, &world, "Waiting")?;
    let (actor, _actor_peer) = java_sound_recipient(&server, &world, "Arriving")?;
    let mut config = viewer.config.load_full().as_ref().clone();
    config.view_distance = std::num::NonZeroU8::new(2).unwrap();
    viewer
        .watched_section
        .store(Cylindrical::new(Vector2::new(0, 0), config.view_distance));
    viewer.config.store(Arc::new(config));
    viewer.get_entity().set_pos(Vector3::new(8., 64., 8.));
    viewer
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(Vector2::new(2, 0));
    actor.get_entity().set_pos(Vector3::new(41., 64., 8.));
    let tracked = track(&world, &actor)?;
    tracked.update_player(&viewer, &world);
    assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
    actor.get_entity().set_pos(Vector3::new(39., 64., 8.));
    assert!(tracked.entered_chunk().is_none());
    world.entity_tracker.update_player_position(&actor, &world);
    viewer.get_entity().velocity_dirty.store(true, Relaxed);
    TrackingBatch::apply_in_region(
        &world,
        std::slice::from_ref(&actor),
        std::slice::from_ref(&tracked),
        true,
    );
    assert!(viewer.get_entity().velocity_dirty.load(Relaxed));
    world.entity_tracker.update_all(&world);
    assert!(tracked.is_seen_by(&viewer.gameprofile.id));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_viewer_moving_during_a_split_drops_a_stationary_actor_on_reunion() -> Result<(), Error> {
    use crate::entity::passive::cow::CowEntity;
    use pumpkin_world::region::DeferredRegions;
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, _peer) = java_sound_recipient(&server, &world, "Traveller")?;
    viewer.get_entity().set_pos(Vector3::new(4104., 64., 8.));
    track(&world, &viewer)?;
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(4102., 64., 8.),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(cow.clone()));
    let actor = world
        .entity_tracker
        .get_tracked_entity(cow.get_entity().entity_id)
        .ok_or("Missing actor")?;
    actor.add_pairing(&viewer);
    assert!(actor.is_seen_by(&viewer.gameprofile.id));
    viewer.get_entity().set_pos(Vector3::new(8., 64., 8.));
    viewer.watched_section.store(Cylindrical::new(
        Vector2::new(0, 0),
        std::num::NonZeroU8::new(3).unwrap(),
    ));
    world.maintain_regions().await?;
    let far = world
        .regions()
        .region_at(Vector2::new(256, 0))
        .ok_or("Missing region")?;
    let mut deferred = DeferredRegions::default();
    let _only_far = world
        .regions()
        .defer_regions(&mut deferred, &std::iter::once(far).collect());
    world.entity_tracker.update_player_position(&viewer, &world);
    let before = actor.tick_count.load(Relaxed);
    world
        .entity_tracker
        .update_all_except(&world, &world.ticking_chunks(&deferred));
    assert_eq!(actor.tick_count.load(Relaxed), before);
    world.entity_tracker.update_all(&world);
    assert_eq!(actor.tick_count.load(Relaxed), before + 1);
    assert!(!actor.is_seen_by(&viewer.gameprofile.id));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chunk_pairings_share_members_until_respawn_or_removal() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let tracker = &world.entity_tracker;
    let (actor, _peer) = java_sound_recipient(&server, &world, "Tracked")?;
    let (viewer, _peer) = java_sound_recipient(&server, &world, "Watching")?;
    let empty = tracker.members();
    let initial = track(&world, &actor)?;
    let members = tracker.members();
    assert!(!Arc::ptr_eq(&empty, &members));
    assert!(members.iter().any(|entry| Arc::ptr_eq(entry, &initial)));
    let entity = actor.get_entity();
    let before = entity.chunk_pos.load();
    entity.set_pos(actor.position() + Vector3::new(48.0, 0.0, 0.0));
    let after = entity.chunk_pos.load();
    assert_ne!(before, after);
    assert!(Arc::ptr_eq(&members, &tracker.members()));
    assert!(tracker.has_tracked_in_chunk(after));
    assert!(!tracker.has_tracked_in_chunk(before));

    tracker.respawn_entity(&(actor.clone() as Arc<dyn EntityBase>), &world);
    let current = tracker
        .get_tracked_entity(actor.entity_id())
        .ok_or("Missing replacement")?;
    let fresh = tracker.members();
    assert!(!Arc::ptr_eq(&fresh, &members));
    assert!(fresh.iter().any(|entry| Arc::ptr_eq(entry, &current)));
    assert!(!fresh.iter().any(|entry| Arc::ptr_eq(entry, &initial)));
    current.add_pairing(&viewer);
    tracker.for_each_entity_tracked_by(&viewer, |entity| {
        tracker.remove_entity(entity.as_ref(), &world);
    });
    assert!(!tracker.has_tracked_in_chunk(after));
    assert!(
        tracker
            .members()
            .iter()
            .all(|entry| entry.entity_id != actor.entity_id())
    );
    server.shutdown().await;
    Ok(())
}

struct Crowd {
    players: Vec<Arc<Player>>,
    readers: Vec<Reader>,
    actors: Vec<TrackedEntity>,
}

impl Crowd {
    fn new(server: &Arc<crate::server::Server>, world: &Arc<World>) -> Result<Self, Error> {
        let mut players = Vec::new();
        let mut readers = Vec::new();
        for i in 0..32 {
            let (player, peer) = java_sound_recipient(server, world, &format!("Crowd{i}"))?;
            players.push(player);
            readers.push(TCPNetworkDecoder::new(BufReader::new(peer)));
        }
        let mut actors = Vec::new();
        for player in &players {
            let tracked = TrackedEntity::new(player.clone(), 64, 1, false);
            for peer in &players {
                if !Arc::ptr_eq(player, peer) {
                    tracked.insert_viewer(peer).ok_or("Missing pairing")?;
                }
            }
            actors.push(tracked);
        }
        Ok(Self {
            players,
            readers,
            actors,
        })
    }

    fn begin(&self, world: &World) -> crate::net::java::PacketBatch {
        world.packet_batch(self.players.iter().rev().map(AsRef::as_ref))
    }

    fn turn(&self, world: &World, index: usize, angle: u8) {
        let actor = &self.actors[index];
        let id = VarInt(actor.entity_id);
        actor.send_player_move(
            world,
            &CUpdateEntityRot::new(id, angle, 0, true),
            Some(&CHeadRot::new(id, angle)),
        );
    }
}

#[tokio::test]
async fn a_full_roster_shares_movement_until_visibility_changes() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let batch = crowd.begin(&world);
    for i in 0..2100 {
        if i == 93 {
            assert!(
                crowd.players[3]
                    .client
                    .java()
                    .unwrap()
                    .try_send_packet(&CHeadRot::new(7.into(), 88))
            );
        }
        crowd.turn(&world, i % 32, i as u8);
    }
    for actor in &crowd.actors {
        let viewers = actor.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        assert!(
            viewers.audience.get().is_none(),
            "created a separate audience for every actor"
        );
    }
    crowd.actors[1].forget_player(&crowd.players[2]);
    crowd.turn(&world, 1, 9);
    crowd.actors[1]
        .insert_viewer(&crowd.players[2])
        .ok_or("Missing replacement pairing")?;
    crowd.turn(&world, 1, 10);
    drop(batch);

    for (viewer, (player, reader)) in crowd.players.iter().zip(&mut crowd.readers).enumerate() {
        let received = packets(player, reader).await?;
        let mut iter = received.iter();
        for i in 0..2100 {
            if i == 93 && viewer == 3 {
                assert_packet(
                    iter.next().ok_or("Lost individual packet")?,
                    &CHeadRot::new(7.into(), 88),
                )?;
            }
            if i % 32 != viewer {
                let id = VarInt(crowd.actors[i % 32].entity_id);
                assert_packet(
                    iter.next().ok_or("Missing body")?,
                    &CUpdateEntityRot::new(id, i as u8, 0, true),
                )?;
                assert_packet(
                    iter.next().ok_or("Missing head")?,
                    &CHeadRot::new(id, i as u8),
                )?;
            }
        }
        let id = VarInt(crowd.actors[1].entity_id);
        for angle in [9, 10] {
            if viewer != 1 && (angle == 10 || viewer != 2) {
                assert_packet(
                    iter.next().ok_or("Lost body after change")?,
                    &CUpdateEntityRot::new(id, angle, 0, true),
                )?;
                assert_packet(
                    iter.next().ok_or("Lost head after change")?,
                    &CHeadRot::new(id, angle),
                )?;
            }
        }
        assert!(iter.next().is_none());
        assert_eq!(player.client.pending_bytes(), 0);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_unrelated_player_does_not_split_a_crowds_movement() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let (distant, peer) = java_sound_recipient(&server, &world, "Distant")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));

    for extra_slot in [false, true] {
        let group = world.packet_batch(
            crowd
                .players
                .iter()
                .map(AsRef::as_ref)
                .chain(extra_slot.then_some(distant.as_ref())),
        );
        for i in 0..32 {
            crowd.turn(&world, i, i as u8);
        }
        drop(group);
        assert!(packets(&distant, &mut reader).await?.is_empty());
        for (i, actor) in crowd.actors.iter().enumerate() {
            assert!(actor.seen_by.read().unwrap().audience.get().is_none());
            let received = packets(&crowd.players[i], &mut crowd.readers[i]).await?;
            assert_eq!(received.len(), 62);
            for (pair, sender) in received
                .as_chunks::<2>()
                .0
                .iter()
                .zip((0..32).filter(|n| *n != i))
            {
                let id = VarInt(crowd.actors[sender].entity_id);
                assert_packet(&pair[0], &CUpdateEntityRot::new(id, sender as u8, 0, true))?;
                assert_packet(&pair[1], &CHeadRot::new(id, sender as u8))?;
            }
        }
    }

    // Keep the viewer count unchanged while replacing one connection.
    let batch = crowd.begin(&world);
    crowd.turn(&world, 1, 2);
    crowd.actors[2].forget_player(&crowd.players[0]);
    crowd.actors[2]
        .insert_viewer(&distant)
        .ok_or("Missing replacement")?;
    crowd.turn(&world, 2, 3);
    drop(batch);
    let removed = packets(&crowd.players[0], &mut crowd.readers[0]).await?;
    assert_eq!(removed.len(), 2);
    assert_packet(
        &removed[1],
        &CHeadRot::new(VarInt(crowd.actors[1].entity_id), 2),
    )?;
    let added = packets(&distant, &mut reader).await?;
    assert_eq!(added.len(), 2);
    assert_packet(
        &added[1],
        &CHeadRot::new(VarInt(crowd.actors[2].entity_id), 3),
    )?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn busy_receivers_keep_their_order_without_splitting_the_crowd() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    for (count, debt) in [(1, 48 * 1024), (12, 48 * 1024), (12, 64 * 1024)] {
        let busy = 1..=count;
        let slow = crowd.players[busy.clone()]
            .iter()
            .map(|player| player.client.java().ok_or("Missing Java connection"))
            .collect::<Result<Vec<_>, _>>()?;
        let batch = crowd.begin(&world);
        for client in &slow {
            client.pending_bytes.fetch_add(debt, Relaxed);
        }
        for i in 0..32 {
            crowd.turn(&world, i, i as u8);
            assert!(slow[0].try_send_packet(&CHeadRot::new(VarInt(7), i as u8)));
        }
        drop(batch);
        for client in &slow {
            client.pending_bytes.fetch_sub(debt, Relaxed);
        }
        // Draining the socket doesn't restore the position the viewer missed.
        let recovery = crowd.begin(&world);
        crowd.turn(&world, 0, 77);
        drop(recovery);
        for actor in &crowd.actors {
            assert!(actor.seen_by.read().unwrap().audience.get().is_none());
            actor.flush_player_moves(&world);
        }

        for (i, (player, reader)) in crowd.players.iter().zip(&mut crowd.readers).enumerate() {
            let received = packets(player, reader).await?;
            let mut iter = received.iter();
            let missed = busy.contains(&i) && debt == 64 * 1024;
            for (sender, actor) in crowd.actors.iter().enumerate() {
                let id = VarInt(actor.entity_id);
                if i != sender && !missed {
                    assert_packet(
                        iter.next().ok_or("Missing body")?,
                        &CUpdateEntityRot::new(id, sender as u8, 0, true),
                    )?;
                    assert_packet(
                        iter.next().ok_or("Missing head")?,
                        &CHeadRot::new(id, sender as u8),
                    )?;
                }
                if i == 1 {
                    assert_packet(
                        iter.next().ok_or("Missing private packet")?,
                        &CHeadRot::new(VarInt(7), sender as u8),
                    )?;
                }
            }
            if i != 0 && !missed {
                let id = VarInt(crowd.actors[0].entity_id);
                assert_packet(
                    iter.next().ok_or("Missing recovery turn")?,
                    &CUpdateEntityRot::new(id, 77, 0, true),
                )?;
                assert_packet(
                    iter.next().ok_or("Missing recovery head")?,
                    &CHeadRot::new(id, 77),
                )?;
            }
            if missed {
                for _ in 1..32 {
                    assert_eq!(
                        iter.next().ok_or("Missing correction")?.id,
                        CEntityPositionSync::to_id(CURRENT_MC_VERSION)
                    );
                }
            }
            assert!(iter.next().is_none());
            assert_eq!(player.client.pending_bytes(), 0);
        }
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_correction_only_suppresses_movement_from_the_same_actor() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let debt = 64 * 1024;
    let slow = &crowd.players[1..=12];
    for player in slow {
        player
            .client
            .java()
            .unwrap()
            .pending_bytes
            .fetch_add(debt, Relaxed);
    }
    let batch = crowd.begin(&world);
    crowd.turn(&world, 0, 10);
    drop(batch);
    for player in slow {
        player
            .client
            .java()
            .unwrap()
            .pending_bytes
            .fetch_sub(debt, Relaxed);
    }

    let recovery = crowd.begin(&world);
    let velocity = CEntityVelocity::new(
        crowd.actors[0].entity_id.into(),
        Vector3::new(0.125, -0.01, 0.0),
    );
    crowd.turn(&world, 0, 11);
    crowd.turn(&world, 13, 90);
    crowd.actors[0].send_to_tracking_players(&velocity, &world);
    drop(recovery);
    assert!(
        crowd.actors[0]
            .seen_by
            .read()
            .unwrap()
            .audience
            .get()
            .is_none()
    );
    crowd.actors[0].flush_player_moves(&world);
    let other = VarInt(crowd.actors[13].entity_id);
    for (viewer, reader) in slow.iter().zip(&mut crowd.readers[1..=12]) {
        let received = packets(viewer, reader).await?;
        assert_eq!(received.len(), 4);
        assert_packet(&received[0], &CUpdateEntityRot::new(other, 90, 0, true))?;
        assert_packet(&received[1], &CHeadRot::new(other, 90))?;
        assert_packet(&received[2], &velocity)?;
        assert_eq!(
            received[3].id,
            CEntityPositionSync::to_id(CURRENT_MC_VERSION)
        );
        assert_eq!(viewer.client.pending_bytes(), 0);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_velocity_stream_skips_unpaired_viewers_across_full_buffers() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let batch = crowd.begin(&world);
    let blocked = crowd.players[4].client.java().ok_or("Missing receiver")?;
    let almost_full = crate::net::MAX_PENDING_BYTES - 1;
    blocked.pending_bytes.store(almost_full, Relaxed);
    for (i, actor) in crowd.actors.iter().enumerate() {
        actor.forget_player(&crowd.players[(i + 1) % 32]);
    }
    let packet = |i: usize| {
        CEntityVelocity::new(
            crowd.actors[i % 32].entity_id.into(),
            Vector3::new(i as f64 * 0.001, -0.01, 0.25),
        )
    };
    for i in 0..2200 {
        let index = i % 32;
        if i == 1100 {
            for (j, actor) in crowd.actors.iter().enumerate() {
                actor
                    .insert_viewer(&crowd.players[(j + 1) % 32])
                    .ok_or("Missing pairing")?;
            }
        }
        crowd.actors[index].send_to_tracking_players(&packet(i), &world);
    }
    drop(batch);
    assert!(blocked.is_closed());
    assert_eq!(blocked.pending_bytes.load(Relaxed), almost_full);
    blocked.pending_bytes.store(0, Relaxed);
    for (viewer, (player, reader)) in crowd.players.iter().zip(&mut crowd.readers).enumerate() {
        assert!(
            crowd.actors[viewer]
                .seen_by
                .read()
                .unwrap()
                .audience
                .get()
                .is_none()
        );
        if viewer == 4 {
            continue;
        }
        let received = packets(player, reader).await?;
        let mut iter = received.iter();
        for i in 0..2200 {
            if viewer != i % 32 && (i >= 1100 || viewer != (i + 1) % 32) {
                assert_packet(iter.next().ok_or("Missing velocity")?, &packet(i))?;
            }
        }
        assert!(iter.next().is_none());
        assert_eq!(player.client.pending_bytes(), 0);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn nearby_sounds_and_swings_preserve_each_viewers_movement_order() -> Result<(), Error> {
    use pumpkin_data::sound::SoundCategory;
    use pumpkin_protocol::java::client::play::{CSoundEffect, CSwingArm};
    use pumpkin_util::Hand;
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let nearby = Vector3::new(0.5, 64.0, 0.5);
    let far = Vector3::new(34.5, 64.0, 0.5);
    let batch = crowd.begin(&world);
    let (late, peer) = java_sound_recipient(&server, &world, "Late")?;
    let mut late_reader = TCPNetworkDecoder::new(BufReader::new(peer));
    late.get_entity().set_pos(nearby);
    for player in &crowd.players {
        player.get_entity().set_pos(nearby);
    }

    let sender = &crowd.players[5];
    for i in 0..32 {
        crowd.turn(&world, i, i as u8);
        crowd.players[2]
            .get_entity()
            .set_pos(if i % 2 == 0 { far } else { nearby });
        world.play_sound_raw_expect(sender, 1, SoundCategory::Players, &nearby, 1.0, 1.0);
        sender.swing_hand(Hand::Right, false);
    }
    drop(batch);

    let swing = CSwingArm::new(sender.entity_id().into(), false);
    let sound = CSoundEffect::to_id(CURRENT_MC_VERSION);
    let late_packets = packets(&late, &mut late_reader).await?;
    assert_eq!(late_packets.len(), 64);
    for pair in late_packets.as_chunks::<2>().0 {
        assert_eq!(pair[0].id, sound);
        assert_packet(&pair[1], &swing)?;
    }
    for (index, (player, reader)) in crowd.players.iter().zip(&mut crowd.readers).enumerate() {
        let received = packets(player, reader).await?;
        let mut stream = received.iter();
        for (i, actor) in crowd.actors.iter().enumerate() {
            if index != i {
                let id = VarInt(actor.entity_id);
                assert_packet(
                    stream.next().ok_or("Missing body")?,
                    &CUpdateEntityRot::new(id, i as u8, 0, true),
                )?;
                assert_packet(
                    stream.next().ok_or("Missing head")?,
                    &CHeadRot::new(id, i as u8),
                )?;
            }
            if index != 5 {
                if index != 2 || i % 2 != 0 {
                    assert_eq!(stream.next().ok_or("Missing sound")?.id, sound);
                }
                assert_packet(stream.next().ok_or("Missing swing")?, &swing)?;
            }
        }
        assert!(stream.next().is_none());
        assert_eq!(player.client.pending_bytes(), 0);
    }
    for actor in &crowd.actors {
        assert!(
            actor.seen_by.read().unwrap().audience.get().is_none(),
            "local broadcasts interrupted the movement stream"
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn interleaved_private_packets_stop_reopening_short_streams() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let batch = crowd.begin(&world);
    for i in 0..32 {
        crowd.turn(&world, i, i as u8);
        let client = crowd.players[i]
            .client
            .java()
            .ok_or("Missing Java client")?;
        assert!(client.try_send_packet(&CHeadRot::new(7.into(), 90)));
    }
    drop(batch);
    assert!(
        crowd.actors[31]
            .seen_by
            .read()
            .unwrap()
            .audience
            .get()
            .is_some()
    );
    for (i, (player, reader)) in crowd.players.iter().zip(&mut crowd.readers).enumerate() {
        let received = packets(player, reader).await?;
        assert_eq!(received.len(), 63);
        assert_packet(&received[2 * i], &CHeadRot::new(7.into(), 90))?;
        assert_eq!(player.client.pending_bytes(), 0);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_disconnect_stops_an_open_movement_stream_at_the_last_accepted_body() -> Result<(), Error>
{
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let batch = crowd.begin(&world);
    crowd.turn(&world, 1, 1);
    crowd.players[2].client.java().unwrap().close();
    crowd.turn(&world, 3, 2);
    drop(batch);
    let id = VarInt(crowd.actors[1].entity_id);
    let bytes = JavaClient::encode_packet(&CUpdateEntityRot::new(id, 1, 0, true))
        .unwrap()
        .len()
        + JavaClient::encode_packet(&CHeadRot::new(id, 1))
            .unwrap()
            .len();
    assert_eq!(crowd.players[2].client.pending_bytes(), bytes);
    for (index, n) in [(0, 4), (1, 2), (3, 2)] {
        assert_eq!(
            packets(&crowd.players[index], &mut crowd.readers[index])
                .await?
                .len(),
            n
        );
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_correction_keeps_one_viewer_off_the_shared_stream() -> Result<(), Error> {
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    struct Filter(AtomicU32);
    impl EventRwHandler<PacketSentEvent> for Filter {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.fetch_add(1, Relaxed);
                if event.packet_id == CEntityPositionSync::to_id(CURRENT_MC_VERSION) {
                    event.cancelled = true;
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let batch = crowd.begin(&world);
    crowd.turn(&world, 1, 0);
    let filter = Arc::new(Filter(AtomicU32::new(0)));
    server.plugin_manager.register_blocking(
        filter.clone(),
        EventPriority::Normal,
        Some("Filter".into()),
    );
    crowd.turn(&world, 1, 1);
    drop(batch);
    for (index, player) in crowd.players.iter().enumerate() {
        assert_eq!(
            packets(player, &mut crowd.readers[index]).await?.len(),
            if index == 1 { 0 } else { 4 }
        );
    }
    assert!(filter.0.load(Relaxed) >= 62);
    let _ = server.plugin_manager.unregister_handlers("Filter");
    let viewer = &crowd.players[2];
    let pending = &viewer.client.java().unwrap().pending_bytes;
    pending.fetch_add(64 * 1024, Relaxed);
    let batch = crowd.begin(&world);
    crowd.turn(&world, 1, 2);
    drop(batch);
    pending.fetch_sub(64 * 1024, Relaxed);
    assert!(packets(viewer, &mut crowd.readers[2]).await?.is_empty());
    server
        .plugin_manager
        .register_blocking(filter, EventPriority::Normal, Some("Filter".into()));
    let actor = &crowd.actors[1];
    actor.flush_player_moves(&world);
    assert!(packets(viewer, &mut crowd.readers[2]).await?.is_empty());
    actor.flush_player_moves(&world);
    let _ = server.plugin_manager.unregister_handlers("Filter");
    let batch = crowd.begin(&world);
    crowd.turn(&world, 1, 3);
    drop(batch);
    actor.flush_player_moves(&world);
    let received = packets(viewer, &mut crowd.readers[2]).await?;
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0].id,
        CEntityPositionSync::to_id(CURRENT_MC_VERSION)
    );
    assert_eq!(
        packets(&crowd.players[3], &mut crowd.readers[3])
            .await?
            .len(),
        4
    );
    server.shutdown().await;
    Ok(())
}

fn check_shared_pressure(
    tracked: &TrackedEntity,
    pending: &Arc<std::sync::atomic::AtomicUsize>,
) -> Result<(), Error> {
    let viewers = tracked
        .seen_by
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    let rejected = viewers
        .direct()
        .ok_or("Missing audience")?
        .send(&Bytes::from_static(&[9]), None, 64 * 1024, |_| true)
        .ok_or("No shared packet group")?;
    assert_eq!(rejected.len(), 1);
    assert!(Arc::ptr_eq(
        &rejected[0]
            .player
            .client
            .java()
            .ok_or("Missing Java client")?
            .pending_bytes,
        pending
    ));
    Ok(())
}

#[tokio::test]
async fn a_shared_broadcast_keeps_each_viewers_packet_order_across_pairing_changes()
-> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Moving")?;
    let id = VarInt(actor.entity_id());
    let tracked = TrackedEntity::new(actor, 64, 1, false);
    let mut viewers = Vec::new();
    for i in 0..18 {
        let (player, peer) = java_sound_recipient(&server, &world, &format!("V{i}"))?;
        tracked.insert_viewer(&player).ok_or("Missing pairing")?;
        viewers.push((player, TCPNetworkDecoder::new(BufReader::new(peer))));
    }
    {
        let initial = tracked
            .seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(initial.direct().is_none());
        assert!(initial.audience.get().is_none());
    };
    let batch = world.packet_batch(viewers.iter().map(|(player, _)| player.as_ref()));
    let client = viewers[0].0.client.java().ok_or("Missing Java client")?;
    let pending = &viewers[1]
        .0
        .client
        .java()
        .ok_or("Missing Java client")?
        .pending_bytes;
    let turn = |angle| {
        let body = CUpdateEntityRot::new(id, angle, 0, true);
        tracked.send_player_move(&world, &body, Some(&CHeadRot::new(id, angle)));
    };
    turn(1);
    assert!(client.try_send_packet(&CHeadRot::new(id, 99)));
    tracked.forget_player(&viewers[2].0);
    turn(2);
    tracked
        .insert_viewer(&viewers[2].0)
        .ok_or("Missing new pairing")?;
    pending.fetch_add(64 * 1024, Relaxed);
    check_shared_pressure(&tracked, pending)?;
    turn(3);
    pending.fetch_sub(64 * 1024, Relaxed);
    turn(4);
    tracked.flush_player_moves(&world);
    for angle in 5..=70 {
        turn(angle);
    }
    drop(batch);

    for (i, (viewer, reader)) in viewers.iter_mut().enumerate() {
        let received = packets(viewer, reader).await?;
        let mut received = received.iter();
        for angle in 1..=70 {
            if i == 2 && angle == 2 {
                continue;
            }
            if i != 1 && angle == 3 {
                assert_eq!(received.next().ok_or("Missing group marker")?.id, 9);
            }
            if i == 1 && matches!(angle, 3 | 4) {
                if angle == 4 {
                    assert_eq!(
                        received.next().ok_or("Missing correction")?.id,
                        CEntityPositionSync::to_id(CURRENT_MC_VERSION)
                    );
                }
                continue;
            }
            assert_packet(
                received.next().ok_or("Missing movement")?,
                &CUpdateEntityRot::new(id, angle, 0, true),
            )?;
            assert_packet(
                received.next().ok_or("Missing head")?,
                &CHeadRot::new(id, angle),
            )?;
            if i == 0 && angle == 1 {
                assert_packet(
                    received.next().ok_or("Missing individual update")?,
                    &CHeadRot::new(id, 99),
                )?;
            }
        }
        assert!(received.next().is_none());
        assert_eq!(viewer.client.pending_bytes(), 0);
    }
    server.shutdown().await;
    Ok(())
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
    entity.set_pos(Vector3::new(4.0, 64.0, 2.0));
    tracked.send_player_move(&world, &movement, None);
    let sent = packets(&viewer, &mut reader).await?;
    assert_eq!(sent.len(), 1);
    assert_packet(&sent[0], &movement)?;
    pending.fetch_sub(64 * 1024, Relaxed);
    server.shutdown().await;
    Ok(())
}

struct ChangePairingOnEncode<'a> {
    tracked: &'a TrackedEntity,
    viewer: &'a Arc<Player>,
    rejoin: bool,
}

impl ChangePairingOnEncode<'_> {
    fn change_pairing(&self) {
        assert!(
            self.tracked.seen_by.try_write().is_ok(),
            "pairing locked during serialization"
        );
        self.tracked.forget_player(self.viewer);
        if self.rejoin {
            assert!(self.tracked.insert_viewer(self.viewer).is_some());
        }
    }
}

impl Packet for ChangePairingOnEncode<'_> {
    const PACKET_ID: i32 = CSetTime::PACKET_ID;
}

impl PacketWrite for ChangePairingOnEncode<'_> {
    fn write<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        self.change_pairing();
        CSetTime::new(55).write(writer)
    }
}

impl MultiVersionJavaPacket for ChangePairingOnEncode<'_> {
    fn to_id(version: pumpkin_util::version::JavaMinecraftVersion) -> i32 {
        CHeadRot::to_id(version)
    }
}

impl ClientPacket for ChangePairingOnEncode<'_> {
    fn write_packet_data(
        &self,
        write: impl std::io::Write,
        version: &pumpkin_util::version::JavaMinecraftVersion,
    ) -> Result<(), pumpkin_protocol::ser::WritingError> {
        self.change_pairing();
        CHeadRot::new(VarInt(self.tracked.entity_id), 55).write_packet_data(write, version)
    }
}

mod late_observer {
    use super::*;
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;

    #[derive(Default)]
    struct CancelPairingPackets {
        heads: AtomicU32,
        removals: AtomicU32,
    }

    impl EventRwHandler<PacketSentEvent> for CancelPairingPackets {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CHeadRot::to_id(CURRENT_MC_VERSION) {
                    self.heads.fetch_add(1, Relaxed);
                    event.cancelled = true;
                } else if event.packet_id == CRemoveEntities::to_id(CURRENT_MC_VERSION) {
                    self.removals.fetch_add(1, Relaxed);
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test]
    async fn a_handler_registered_during_encoding_can_cancel_a_subset_broadcast()
    -> Result<(), Error> {
        struct RegisterOnEncode<'a>(&'a Server, Arc<CancelPairingPackets>);

        impl MultiVersionJavaPacket for RegisterOnEncode<'_> {
            fn to_id(version: pumpkin_util::version::JavaMinecraftVersion) -> i32 {
                CHeadRot::to_id(version)
            }
        }

        impl ClientPacket for RegisterOnEncode<'_> {
            fn write_packet_data(
                &self,
                write: impl std::io::Write,
                version: &pumpkin_util::version::JavaMinecraftVersion,
            ) -> Result<(), pumpkin_protocol::ser::WritingError> {
                self.0.plugin_manager.register_blocking(
                    self.1.clone(),
                    EventPriority::Normal,
                    None,
                );
                CHeadRot::new(VarInt(7), 55).write_packet_data(write, version)
            }
        }

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (viewer, peer) = java_sound_recipient(&server, &world, "Watcher")?;
        let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
        let cancel = Arc::new(CancelPairingPackets::default());
        let packet = RegisterOnEncode(&server, cancel.clone());
        world.broadcast_packet_except_editioned(&[], &packet, &CSetTime::new(55));
        assert!(packets(&viewer, &mut reader).await?.is_empty());
        assert_eq!(cancel.heads.load(Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_custom_spawn_can_register_an_observer_before_emitting_its_packets()
    -> Result<(), Error> {
        struct Spawn {
            entity: Entity,
            observer: Arc<CancelPairingPackets>,
        }
        impl EntityBase for Spawn {
            fn get_entity(&self) -> &Entity {
                &self.entity
            }
            fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
                None
            }
            fn cast_any(&self) -> &dyn std::any::Any {
                self
            }
            fn send_java_spawn_packets(&self, client: &JavaClient, send: &mut dyn FnMut(Bytes)) {
                let server = self.entity.world.load().server.upgrade().unwrap();
                server.plugin_manager.register_blocking(
                    self.observer.clone(),
                    EventPriority::Normal,
                    None,
                );
                send(
                    client
                        .serialize_packet(&CHeadRot::new(VarInt(self.entity.entity_id), 55))
                        .unwrap(),
                );
            }
        }

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (viewer, peer) = java_sound_recipient(&server, &world, "Observer")?;
        let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
        let observer = Arc::new(CancelPairingPackets::default());
        let actor = Arc::new(Spawn {
            entity: Entity::new(world.clone(), Vector3::new(8., 64., 8.), &EntityType::COW),
            observer: observer.clone(),
        });
        let tracked = TrackedEntity::new(actor, 64, 1, false);
        let (first, first_peer) = java_sound_recipient(&server, &world, "Before")?;
        let (last, last_peer) = java_sound_recipient(&server, &world, "After")?;
        for leaving in [&first, &last] {
            leaving.watched_section.store(Cylindrical::new(
                Vector2::new(100, 100),
                std::num::NonZeroU8::new(3).unwrap(),
            ));
            tracked
                .insert_viewer(leaving)
                .ok_or("Missing original pairing")?;
        }
        let center = Vector2::new(0, 0);
        viewer.get_entity().set_pos(Vector3::new(8., 64., 8.));
        viewer.watched_section.store(Cylindrical::new(
            center,
            std::num::NonZeroU8::new(3).unwrap(),
        ));
        viewer
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(center);
        tracked.update_players(&[first.clone(), viewer.clone(), last.clone()], &world);
        let removed = |packet: &RawPacket| packet.id == CRemoveEntities::to_id(CURRENT_MC_VERSION);
        let mut before = TCPNetworkDecoder::new(BufReader::new(first_peer));
        let mut after = TCPNetworkDecoder::new(BufReader::new(last_peer));
        assert!(packets(&first, &mut before).await?.iter().any(removed));
        assert!(!packets(&last, &mut after).await?.iter().any(removed));
        assert_eq!(observer.removals.load(Relaxed), 1);
        assert!(
            !packets(&viewer, &mut reader)
                .await?
                .iter()
                .any(|packet| packet.id == CHeadRot::to_id(CURRENT_MC_VERSION))
        );
        assert_eq!(observer.heads.load(Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }
}

#[tokio::test]
async fn a_serializer_can_remove_its_viewer_before_a_broadcast() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Sender")?;
    let (viewer, peer) = java_sound_recipient(&server, &world, "Watcher")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
    let tracked = TrackedEntity::new(actor, 64, 1, false);
    for filtered in [false, true] {
        tracked.insert_viewer(&viewer).ok_or("Missing pairing")?;
        let packet = ChangePairingOnEncode {
            tracked: &tracked,
            viewer: &viewer,
            rejoin: false,
        };
        if filtered {
            tracked.send_to_tracking_players_filtered(&packet, &world, |_| true);
        } else {
            tracked.send_to_tracking_players(&packet, &world);
        }
        assert!(!tracked.has_viewers());
        assert!(packets(&viewer, &mut reader).await?.is_empty());
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_update_skips_a_viewer_who_rejoined_during_encoding() -> Result<(), Error> {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut crowd = Crowd::new(&server, &world)?;
    let tracked = &crowd.actors[0];
    let packet = ChangePairingOnEncode {
        tracked,
        viewer: &crowd.players[1],
        rejoin: true,
    };
    let head = |angle| CHeadRot::new(VarInt(tracked.entity_id), angle);
    for filtered in [false, true] {
        let batch = crowd.begin(&world);
        tracked.send_to_tracking_players(&head(54), &world);
        if filtered {
            tracked.send_to_tracking_players_filtered(&packet, &world, |_| true);
        } else {
            tracked.send_to_tracking_players(&packet, &world);
        }
        tracked.send_to_tracking_players(&head(56), &world);
        drop(batch);
        for (index, (viewer, reader)) in crowd.players.iter().zip(&mut crowd.readers).enumerate() {
            let expected: &[u8] = match index {
                0 => &[],
                1 => &[54, 56],
                _ => &[54, 55, 56],
            };
            let received = packets(viewer, reader).await?;
            assert_eq!(received.len(), expected.len(), "viewer {index}");
            for (actual, &value) in received.iter().zip(expected) {
                assert_packet(actual, &head(value))?;
            }
        }
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deferred_bedrock_broadcast_rechecks_the_pairing_after_encoding() -> Result<(), Error> {
    use crate::net::{
        GameProfile, PlayerConfig,
        bedrock::nethernet::{test_client, test_packets},
    };

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (actor, _peer) = java_sound_recipient(&server, &world, "Sender")?;
    let (java, _java_peer) = java_sound_recipient(&server, &world, "Java")?;
    let client = test_client(&server).await?;
    let viewer = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client.clone())),
        GameProfile {
            id: Uuid::new_v4(),
            name: "Bedrock".to_owned(),
            properties: arc_swap::ArcSwap::default(),
            profile_actions: None,
        },
        PlayerConfig::default(),
        &world,
        GameMode::Survival,
    ));
    client.set_player(viewer.clone());
    let tracked = TrackedEntity::new(actor, 64, 1, false);
    tracked.insert_viewer(&java).ok_or("Missing Java pairing")?;
    let first = tracked
        .insert_viewer(&viewer)
        .ok_or("Missing Bedrock pairing")?;
    let packet = ChangePairingOnEncode {
        tracked: &tracked,
        viewer: &viewer,
        rejoin: true,
    };
    tracked.send_to_tracking_players_bedrock(&packet, &world);
    assert!(first.forgotten.load(Relaxed));
    assert!(test_packets(&client).await.is_empty());

    tracked.send_to_tracking_players_editioned(&packet, &CSetTime::new(55), &world);
    let current = CSetTime::new(56);
    tracked.send_to_tracking_players_bedrock(&current, &world);
    assert_eq!(
        test_packets(&client).await,
        [client.serialize_packet(&current)?]
    );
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

    let mut extra_players = vec![actor.clone(), viewer.clone()];
    let mut peers = Vec::new();
    for i in 0..14 {
        let (other, peer) = java_sound_recipient(&server, &world, &format!("Crowd{i}"))?;
        tracked.add_pairing(&other);
        extra_players.push(other);
        peers.push(peer);
    }
    // Multiple moves before flush coalesce into one relative delta.
    entity.set_pos(Vector3::new(10.5, 64.0, 10.0));
    tracked.mark_player_move_dirty();
    entity.set_pos(Vector3::new(11.0, 64.0, 10.0));
    tracked.mark_player_move_dirty();

    // The late viewer spawns from the updated position before existing viewers get the delta.
    let pending = tracked
        .take_pending_player_move_encoded(&world)
        .ok_or("Expected encoded move")?;
    let seq = pending.seq;
    let (first, second) = pending.java.ok_or("Expected Java move bytes")?;
    let (late_viewer, late_peer) = java_sound_recipient(&server, &world, "Late")?;
    let mut late_reader = TCPNetworkDecoder::new(BufReader::new(late_peer));
    tracked.add_pairing(&late_viewer);
    let spawn_packets = packets(&late_viewer, &mut late_reader).await?;
    assert!(!spawn_packets.is_empty());

    extra_players.push(late_viewer.clone());
    for player in extra_players.iter().skip(1) {
        let chunk = entity.chunk_pos.load();
        player
            .watched_section
            .store(Cylindrical::new(chunk, player.config.load().view_distance));
        player
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(chunk);
    }
    let batch = world.packet_batch(extra_players.iter().map(AsRef::as_ref));
    tracked.send_encoded_player_move(&world, Some(seq), &first, second.as_ref());
    drop(batch);

    let existing_sent = packets(&viewer, &mut viewer_reader).await?;
    assert_eq!(existing_sent.len(), 1);
    assert_packet(
        &existing_sent[0],
        &CUpdateEntityPos::new(VarInt(actor.entity_id()), Vector3::new(4096, 0, 0), true),
    )?;
    // `late_viewer` already spawned at `X=11` (`spawn_move_seq == seq`) and must not get `+1`.
    assert!(packets(&late_viewer, &mut late_reader).await?.is_empty());

    entity.set_pos(Vector3::new(12.0, 64.0, 10.0));
    tracked.mark_player_move_dirty();
    TrackingBatch::apply_all(&world, &extra_players, &TickingChunks::default());
    assert!(
        tracked
            .seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .shared
            .has_shared_route()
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

    drop(peers);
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
