use crate::{
    entity::{EntityBase, ai::test_support, player::Player},
    net::java::CChunkData,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
        world::chunk_send::ChunkSend,
    },
    server::Server,
    world::chunker,
};
use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::ChunkData;
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct Redirect {
    player: Weak<Player>,
    filters: AtomicUsize,
    packets: AtomicUsize,
    destination: Vector3<f64>,
}

impl EventRwHandler<ChunkSend> for Redirect {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, event: &'a mut ChunkSend) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.filters.fetch_add(1, Ordering::Relaxed) == 0 {
                let player = self.player.upgrade().unwrap();
                assert!(event.world.send_center_chunk(&player).await);
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for Redirect {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id == CChunkData::to_id(CURRENT_MC_VERSION) {
                self.packets.fetch_add(1, Ordering::Relaxed);
                let player = &event.player;
                player.request_teleport(Vector3::new(2., 65., 2.), 0., 0.);
                player.request_teleport(self.destination, 30., 20.);
                assert!(player.world().send_center_chunk(player).await);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_preserves_a_redirect_while_the_center_packet_is_in_flight()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server_with(&folder, |config| {
        config.networking.java.view_distance = std::num::NonZero::new(2).unwrap();
    })
    .await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, mut peer) = test_support::java_sound_recipient(&server, &world, "Redirect")?;
    let client = player.client.java().ok_or("missing Java client")?;
    client.spawn_pending.store(true, Ordering::Release);
    let origin = Vector2::new(0, 0);
    let target = Vector2::new(1, 0);
    for pos in [origin, target] {
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
    }
    world.level.maintain_regions_for([origin, target]).await?;
    let start = Vector3::new(1., 64., 1.);
    player.get_entity().set_pos(start);
    chunker::update_position(&player);
    test_support::wait_for_java_packets(&player, &mut peer).await?;
    let redirect = Arc::new(Redirect {
        player: Arc::downgrade(&player),
        filters: AtomicUsize::new(0),
        packets: AtomicUsize::new(0),
        destination: Vector3::new(18., 66., 2.),
    });
    server.plugin_manager.register_blocking::<ChunkSend, _>(
        redirect.clone(),
        EventPriority::Normal,
        None,
    );
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(redirect.clone(), EventPriority::Normal, None);

    let login = world.send_login_position(&player, &server, start, 0., 0.);
    assert!(tokio::time::timeout(Duration::from_secs(3), login).await?);
    assert_eq!(redirect.filters.load(Ordering::Relaxed), 1);
    assert_eq!(redirect.packets.load(Ordering::Relaxed), 1);
    assert_eq!(player.position(), redirect.destination);
    assert_eq!(player.watched_section.load().center, target);
    let (ready, pending) = {
        let sender = player.chunk_sender.lock().unwrap();
        (
            sender.is_chunk_ready(&origin),
            sender.pending_chunks.contains(&target),
        )
    };
    assert!(ready);
    assert!(pending);
    server.shutdown().await;
    Ok(())
}
