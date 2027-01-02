use crate::entity::{EntityBase, ai::test_support};
use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::region::RegionTickTime;
use std::time::{Duration, Instant};
use tokio::{io::BufReader, time::timeout};

fn now() -> RegionTickTime {
    let now = Instant::now();
    RegionTickTime {
        scheduled: now,
        now,
        interval: Duration::from_millis(15),
    }
}

// The simulation pool is shared across tests.
static WORKERS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn occupy_workers(
    server: &super::Server,
) -> Result<Vec<std::sync::mpsc::Sender<()>>, Box<dyn std::error::Error>> {
    let workers = server.simulation_executor.current_num_threads();
    let mut release = Vec::new();
    let (ready, mut started) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..workers {
        let (resume, wait) = std::sync::mpsc::channel::<()>();
        release.push(resume);
        let ready = ready.clone();
        server.simulation_executor.spawn(move || {
            let _ = ready.send(());
            let _ = wait.recv_timeout(Duration::from_secs(5));
        });
    }
    for _ in 0..workers {
        timeout(Duration::from_secs(3), started.recv())
            .await?
            .ok_or("Missing worker")?;
    }
    Ok(release)
}

#[tokio::test]
async fn saturated_workers_leave_one_world_turn_and_release_the_player_flush()
-> Result<(), Box<dyn std::error::Error>> {
    let _workers = WORKERS.lock().await;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let before = world.get_world_age();
    let (viewer, peer) = test_support::java_sound_recipient(&server, &world, "Pulse")?;
    let client = viewer.client.java().ok_or("Missing Java client")?;
    let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));

    let (other, _other_peer) = test_support::java_sound_recipient(&server, &world, "Neighbor")?;
    viewer.get_entity().set_pos(Vector3::new(0.5, 64.0, 0.5));
    other.get_entity().set_pos(Vector3::new(0.75, 64.0, 0.5));
    world.level.maintain_regions().await?;
    let release = occupy_workers(&server).await?;
    let deadline = Duration::from_millis(500);
    for _ in 0..3 {
        timeout(deadline, server.tick_at(Some(now()))).await??;
        assert_eq!(world.get_world_age(), before);
        assert!(client.try_send_packet(&CKeepAlive::new(71)));
        timeout(
            deadline,
            test_support::read_java_packets_through_marker(&mut reader, CURRENT_MC_VERSION, 71),
        )
        .await??;
    }
    server.tick_rate_manager.set_frozen(&server, true);
    server.tick_rate_manager.tick();
    let mut drain = Box::pin(world.finish_regional_ticks());
    assert!(futures::poll!(&mut drain).is_pending());
    drop(release);
    timeout(Duration::from_secs(5), drain).await??;
    assert_eq!(world.get_world_age(), before + 1);
    assert!(other.get_entity().velocity.load().x > 0.0);
    server.tick_rate_manager.set_frozen(&server, false);
    server.tick_rate_manager.tick();
    server.tick().await?;
    assert_eq!(world.get_world_age(), before + 2);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn shutdown_waits_for_the_last_turn_before_saving_players()
-> Result<(), Box<dyn std::error::Error>> {
    let _workers = WORKERS.lock().await;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "LastTurn")?;
    let release = occupy_workers(&server).await?;
    timeout(Duration::from_secs(1), server.tick_at(Some(now()))).await??;
    let app = crate::PumpkinServer {
        server: server.clone(),
        tcp_listener: None,
        nethernet_listener: None,
        standalone: false,
    };
    let connections = tokio_util::task::TaskTracker::new();
    let mut shutdown = Box::pin(app.shutdown(&connections));
    assert!(futures::poll!(&mut shutdown).is_pending());
    let load = || server.player_data_storage.load_data(&player.gameprofile.id);
    assert!(load()?.is_none());
    player.set_experience_level(9, false);
    drop(release);
    timeout(Duration::from_secs(10), shutdown).await?;
    assert_eq!(
        load()?.ok_or("Missing player data")?.get_int("XpLevel"),
        Some(9)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kick_veto_cannot_hold_the_connection_open_during_shutdown()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::net::DisconnectReason;
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, player::player_kick::PlayerKickEvent},
    };
    use pumpkin_util::text::TextComponent;
    use std::sync::Arc;
    struct Veto;
    impl EventRwHandler<PlayerKickEvent> for Veto {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<super::Server>,
            event: &'a mut PlayerKickEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = true;
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Veto")?;
    server
        .plugin_manager
        .register_blocking(Arc::new(Veto), EventPriority::Normal, None);
    player.kick(DisconnectReason::Kicked, &TextComponent::text("Test"));
    assert!(!player.client.closed());

    let app = crate::PumpkinServer {
        server: server.clone(),
        tcp_listener: None,
        nethernet_listener: None,
        standalone: false,
    };
    let connections = tokio_util::task::TaskTracker::new();
    let reader = player.clone();
    connections.spawn(async move {
        reader.client.java().unwrap().await_close_interrupt().await;
    });
    timeout(Duration::from_secs(5), app.shutdown(&connections)).await?;
    assert!(player.client.closed());
    Ok(())
}

#[tokio::test]
async fn cancelling_a_manual_tick_keeps_its_world_reserved_until_the_worker_finishes()
-> Result<(), Box<dyn std::error::Error>> {
    let _workers = WORKERS.lock().await;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let before = world.get_world_age();
    let release = occupy_workers(&server).await?;
    let mut tick = Box::pin(world.tick(&server));
    assert!(futures::poll!(&mut tick).is_pending());
    drop(tick);
    let mut drain = Box::pin(world.finish_regional_ticks());
    let waiting = futures::poll!(&mut drain).is_pending();
    drop(release);
    assert!(
        waiting,
        "the world accepted a drain while its tick was still queued"
    );
    timeout(Duration::from_secs(5), drain).await??;
    assert_eq!(world.get_world_age(), before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_frozen_turn_still_drains_its_players() -> Result<(), Box<dyn std::error::Error>>
{
    let _workers = WORKERS.lock().await;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Frozen")?;
    world.level.maintain_regions().await?;
    let release = occupy_workers(&server).await?;
    let count = || {
        player
            .tick_counter
            .load(std::sync::atomic::Ordering::Acquire)
    };
    let before = count();
    let mut turn = Box::pin(server.tick_players_and_network());
    assert!(futures::poll!(&mut turn).is_pending());
    tokio::task::yield_now().await;
    drop(turn);
    let mut drain = Box::pin(world.finish_regional_ticks());
    let waiting = futures::poll!(&mut drain).is_pending();
    drop(release);
    assert!(
        waiting,
        "the cancelled frozen tick released its player batch early"
    );
    timeout(Duration::from_secs(5), drain).await??;
    assert_eq!(count(), before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn world_shutdown_waits_for_admitted_transfers_and_rejects_late_arrivals()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let other = server.create_world("arrival".into(), Dimension::OVERWORLD);
    assert!(!std::sync::Arc::ptr_eq(&world, &other));
    let (player, _peer) = test_support::java_sound_recipient(&server, &other, "Arrival")?;
    let admission = other
        .admit_transfer(&world)
        .ok_or("Missing transfer permit")?;
    let error = timeout(Duration::from_millis(500), world.shutdown())
        .await?
        .unwrap_err();
    assert!(error.contains("transfer"));
    assert!(!world.regions().is_closed());
    let mut closing = Box::pin(world.shutdown_on_server_stop());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut closing)
            .await
            .is_err()
    );
    drop(admission);
    tokio::time::timeout(Duration::from_secs(5), closing).await??;
    assert!(other.admit_transfer(&world).is_none());
    assert!(world.admit_transfer(&other).is_none());
    assert!(world.add_player(&player).is_err());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_due_function_waits_for_an_abandoned_ordered_turn()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (release, wait) = tokio::sync::oneshot::channel();
    let mut turn =
        Box::pin(
            world.ordered_tick(&server, super::tick_task::TickOrigin::Manual, async move {
                wait.await.unwrap();
                Ok(())
            }),
        );
    assert!(futures::poll!(&mut turn).is_pending());
    drop(turn);
    server
        .scheduled_functions
        .schedule("probe".into(), 0, "test:probe".into(), false, false);
    let mut tick = Box::pin(server.tick_worlds());
    assert!(
        timeout(Duration::from_millis(100), &mut tick)
            .await
            .is_err()
    );
    let waiting = server.scheduled_functions.get_event_ids();
    release.send(()).unwrap();
    timeout(Duration::from_secs(5), tick).await??;
    assert_eq!(waiting, ["probe"]);
    assert!(server.scheduled_functions.get_event_ids().is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn shutdown_waits_for_writes_submitted_by_an_admitted_manual_tick()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let (release, wait) = tokio::sync::oneshot::channel();
    let (send, token) = tokio::sync::oneshot::channel();
    let owner = server.clone();
    let mut tick = Box::pin(server.run_turn(async move {
        wait.await.unwrap();
        let _ = send.send(owner.tick_tasks.token());
        Ok(())
    }));
    assert!(futures::poll!(&mut tick).is_pending());
    drop(tick);
    let mut stop = Box::pin(server.stop_ticking());
    assert!(futures::poll!(&mut stop).is_pending());
    release.send(()).unwrap();
    let writing = timeout(Duration::from_secs(5), token).await??;
    assert!(
        timeout(Duration::from_millis(100), &mut stop)
            .await
            .is_err()
    );
    drop(writing);
    timeout(Duration::from_secs(5), stop).await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn shutdown_drains_a_cancelled_server_tick_even_before_its_first_world()
-> Result<(), Box<dyn std::error::Error>> {
    let _workers = WORKERS.lock().await;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let age = world.get_world_age();
    let release = occupy_workers(&server).await?;
    server
        .scheduled_functions
        .schedule("probe".into(), 0, "test:probe".into(), false, false);
    let mut tick = Box::pin(server.tick_worlds());
    assert!(futures::poll!(&mut tick).is_pending());
    drop(tick);
    let mut closing = Box::pin(server.stop_ticking());
    let waiting = timeout(Duration::from_millis(100), &mut closing)
        .await
        .is_err();
    let pending = server.scheduled_functions.get_event_ids();
    drop(release);
    assert!(waiting, "shutdown finished before the queued function ran");
    assert_eq!(pending, ["probe"]);
    timeout(Duration::from_secs(5), closing).await?;
    assert!(server.scheduled_functions.get_event_ids().is_empty());
    assert_eq!(world.get_world_age(), age + 1);
    assert!(server.tick().await.is_err());
    assert!(matches!(
        world.tick(&server).await,
        Err(crate::world::region::RegionAccessError::Scheduler(
            pumpkin_scheduler::SchedulerError::Stopped
        ))
    ));
    assert_eq!(world.get_world_age(), age + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_server_tick_stays_ahead_of_the_next_manual_tick()
-> Result<(), Box<dyn std::error::Error>> {
    let _workers = WORKERS.lock().await;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let age = world.get_world_age();
    let release = occupy_workers(&server).await?;
    let mut first = Box::pin(server.tick());
    assert!(futures::poll!(&mut first).is_pending());
    drop(first);
    let mut second = Box::pin(server.tick());
    assert!(futures::poll!(&mut second).is_pending());
    drop(release);
    timeout(Duration::from_secs(5), second).await??;
    assert_eq!(world.get_world_age(), age + 2);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn retiring_a_world_keeps_a_stale_handle_from_saving_over_its_successor()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::world_info::data_files::{read_forced_chunks, write_forced_chunks};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let previous = server.create_world("successor".into(), Dimension::OVERWORLD);
    server.unload_world("successor").await?;
    let directory = &previous.level.level_folder.dim_folder;
    let saved = [Vector2::new(13, -7)];
    write_forced_chunks(directory, saved)?;
    assert!(previous.save().await.is_err());
    previous.shutdown().await?;
    assert_eq!(read_forced_chunks(directory), saved);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_event_requesting_shutdown_does_not_join_its_own_tick()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, server::ServerTickStartEvent},
    };
    use std::sync::Arc;

    struct Stop;
    impl EventRwHandler<ServerTickStartEvent> for Stop {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<super::Server>,
            _: &'a mut ServerTickStartEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
                assert!(world.shutdown().await.is_err());
                assert!(server.tick().await.is_err());
                let app = crate::PumpkinServer {
                    server: server.clone(),
                    tcp_listener: None,
                    nethernet_listener: None,
                    standalone: false,
                };
                let connections = tokio_util::task::TaskTracker::new();
                app.shutdown(&connections).await;
                assert!(!connections.is_closed());
                server.shutdown().await;
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    server
        .plugin_manager
        .register_blocking(Arc::new(Stop), EventPriority::Normal, None);
    let token = server.tick_tasks.token();
    timeout(
        Duration::from_secs(2),
        server
            .plugin_manager
            .fire(&server, ServerTickStartEvent::new(0)),
    )
    .await?;
    assert!(server.stop_token.is_cancelled());
    assert!(
        !server
            .get_world_from_dimension(&Dimension::OVERWORLD)
            .regions()
            .is_closed()
    );
    drop(token);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_server_task_can_request_shutdown_without_joining_itself()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let caller = server.clone();
    timeout(
        Duration::from_secs(2),
        server.spawn_task(async move {
            caller.shutdown().await;
        }),
    )
    .await??;
    assert!(server.stop_token.is_cancelled());
    assert!(
        !server
            .get_world_from_dimension(&Dimension::OVERWORLD)
            .regions()
            .is_closed()
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_child_can_join_a_tick_only_after_its_parent_callback_returns()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, server::ServerTickStartEvent},
    };
    use std::sync::Arc;

    struct Probe {
        inner_done: Arc<tokio::sync::Notify>,
        checked: Arc<tokio::sync::Notify>,
        completed: Arc<tokio::sync::Notify>,
        result: tokio::sync::mpsc::UnboundedSender<bool>,
    }
    impl EventRwHandler<ServerTickStartEvent> for Probe {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<super::Server>,
            event: &'a mut ServerTickStartEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.tick == 0 {
                    server
                        .plugin_manager
                        .fire(server, ServerTickStartEvent::new(1))
                        .await;
                    self.inner_done.notify_one();
                    self.checked.notified().await;
                    return;
                }
                let owner = server.clone();
                let inner_done = self.inner_done.clone();
                let checked = self.checked.clone();
                let completed = self.completed.clone();
                let result = self.result.clone();
                server.spawn_task(async move {
                    inner_done.notified().await;
                    let child = owner.clone();
                    let rejected = owner
                        .spawn_task(async move { child.check_tick_context().is_err() })
                        .await
                        .unwrap_or(false);
                    let _ = result.send(rejected);
                    checked.notify_one();
                    completed.notified().await;
                    let _ = result.send(owner.check_tick_context().is_ok());
                });
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let completed = Arc::new(tokio::sync::Notify::new());
    let (result, mut results) = tokio::sync::mpsc::unbounded_channel();
    server.plugin_manager.register_blocking(
        Arc::new(Probe {
            inner_done: Arc::default(),
            checked: Arc::default(),
            completed: completed.clone(),
            result,
        }),
        EventPriority::Normal,
        None,
    );
    timeout(
        Duration::from_secs(2),
        server
            .plugin_manager
            .fire(&server, ServerTickStartEvent::new(0)),
    )
    .await?;
    assert_eq!(results.try_recv(), Ok(true));
    completed.notify_one();
    assert_eq!(
        timeout(Duration::from_secs(2), results.recv()).await?,
        Some(true)
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn client_tasks_cannot_reenter_their_parent_tick() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        net::ClientPlatform,
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, server::ServerTickStartEvent},
        },
    };
    use std::sync::Arc;

    struct Probe {
        clients: [Arc<ClientPlatform>; 2],
        barrier: Arc<tokio::sync::Barrier>,
        result: tokio::sync::mpsc::UnboundedSender<(bool, bool)>,
    }
    impl EventRwHandler<ServerTickStartEvent> for Probe {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<super::Server>,
            _: &'a mut ServerTickStartEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                for client in &self.clients {
                    let owner = server.clone();
                    let barrier = self.barrier.clone();
                    let result = self.result.clone();
                    client
                        .spawn_task(async move {
                            let blocked = owner.check_tick_context().is_err();
                            barrier.wait().await;
                            barrier.wait().await;
                            let _ = result.send((blocked, owner.check_tick_context().is_ok()));
                        })
                        .expect("test connection is open");
                }
                self.barrier.wait().await;
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Dispatch")?;
    let bedrock = crate::net::bedrock::nethernet::test_client(&server).await?;
    let (result, mut results) = tokio::sync::mpsc::unbounded_channel();
    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    server.plugin_manager.register_blocking(
        Arc::new(Probe {
            clients: [
                player.client.clone(),
                Arc::new(ClientPlatform::Bedrock(bedrock)),
            ],
            barrier: barrier.clone(),
            result,
        }),
        EventPriority::Normal,
        None,
    );
    timeout(Duration::from_secs(5), async {
        server
            .plugin_manager
            .fire(&server, ServerTickStartEvent::new(0))
            .await;
        barrier.wait().await;
        for _ in 0..2 {
            assert_eq!(results.recv().await, Some((true, true)));
        }
    })
    .await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_level_task_cannot_join_the_tick_that_spawned_it()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, server::ServerTickStartEvent},
    };
    use std::sync::Arc;

    struct Probe;
    impl EventRwHandler<ServerTickStartEvent> for Probe {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<super::Server>,
            _: &'a mut ServerTickStartEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
                let owner = server.clone();
                let task = world.level.spawn_task(async move { owner.tick().await });
                assert!(task.expect("level runtime").await.unwrap().is_err());
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    server
        .plugin_manager
        .register_blocking(Arc::new(Probe), EventPriority::Normal, None);
    timeout(
        Duration::from_secs(2),
        server
            .plugin_manager
            .fire(&server, ServerTickStartEvent::new(0)),
    )
    .await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_server_child_stops_blocking_level_shutdown_when_its_caller_returns()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let owner = server.clone();
    let target = world.clone();
    let (checked, ready) = tokio::sync::oneshot::channel();
    let (resume, released) = tokio::sync::oneshot::channel();
    let parent = world
        .level
        .spawn_task(async move {
            let child = owner.spawn_task(async move {
                let blocked = target.level.is_current_task() && target.shutdown().await.is_err();
                let _ = checked.send(blocked);
                let _ = released.await;
                target.level.is_current_task()
            });
            (ready.await, child)
        })
        .ok_or("missing level runtime")?;
    let (before, child) = timeout(Duration::from_secs(2), parent).await??;
    let _ = resume.send(());
    let after = timeout(Duration::from_secs(2), child).await??;
    assert_eq!((before?, after), (true, false));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_client_task_cannot_wait_for_its_own_connection_to_drain()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::net::ClientPlatform;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SelfJoin")?;
    let bedrock = crate::net::bedrock::nethernet::test_client(&server).await?;
    for client in [
        player.client.clone(),
        Arc::new(ClientPlatform::Bedrock(bedrock)),
    ] {
        let owner = client.clone();
        let child = client
            .spawn_task(async move {
                match owner.as_ref() {
                    ClientPlatform::Java(java) => java.await_tasks().await,
                    ClientPlatform::Bedrock(bedrock) => bedrock.await_tasks().await,
                    ClientPlatform::SimulatedPlayer(_) => panic!("expected a network client"),
                }
            })
            .ok_or("connection closed early")?;
        timeout(Duration::from_secs(2), child).await??;
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn ordered_ticks_budget_a_quarter_of_the_server_interval()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server_with(&folder, |config| {
        config.world.region_tick_scheduler = false;
    })
    .await?;
    let time = RegionTickTime {
        interval: Duration::from_millis(10),
        ..now()
    };
    let (regional, budget) = server.world_tick_timing(Some(time));
    assert!(regional.is_none());
    assert_eq!(budget, Duration::from_micros(2500));
    assert_eq!(server.world_tick_timing(None).1, Duration::from_millis(12));
    server.shutdown().await;
    Ok(())
}
