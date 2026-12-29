use super::*;

#[derive(Default)]
struct WorldRegions {
    directory: RegionDirectory,
    loaded: FxHashSet<ChunkPos>,
}

impl WorldRegions {
    fn load(&mut self, x: i32, z: i32) {
        let pos = Vector2::new(x, z);
        self.loaded.insert(pos);
        self.directory.chunk_changed(pos);
    }

    fn unload(&mut self, x: i32, z: i32) {
        let pos = Vector2::new(x, z);
        self.loaded.remove(&pos);
        self.directory.chunk_changed(pos);
    }

    fn maintain(&self) {
        futures::executor::block_on(self.directory.maintain(|pos| self.loaded.contains(&pos)))
            .unwrap();
    }

    fn route(&self, x: i32, z: i32) -> RegionRoute {
        self.directory.region_at(Vector2::new(x, z)).unwrap()
    }

    fn owner(&self, route: RegionRoute) -> RegionOwner<()> {
        self.directory.owner(route).unwrap()
    }
}

#[test]
fn chunk_batches_preserve_order_across_cells_and_require_every_route() {
    let mut world = WorldRegions::default();
    world.load(-1, 0);
    world.load(0, 0);
    world.maintain();
    let work = [
        (Vector2::new(-1, 0), 1),
        (Vector2::new(160, 0), 2),
        (Vector2::new(0, 0), 3),
        (Vector2::new(1, 0), 4),
    ];
    assert!(world.directory.group_by_region(work).is_none());

    world.load(160, 0);
    world.maintain();
    let near = world.route(-1, 0);
    let far = world.route(160, 0);
    let groups = world.directory.group_by_region(work).unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[&near.id], (near, vec![1, 3, 4]));
    assert_eq!(groups[&far.id], (far, vec![2]));
}

#[test]
fn chunks_loaded_during_maintenance_still_need_publication() {
    let directory = RegionDirectory::default();
    let first = Vector2::new(0, 0);
    let second = Vector2::new(160, 0);
    directory.chunk_changed(first);
    futures::executor::block_on(directory.maintain(|_| {
        directory.chunk_changed(second);
        true
    }))
    .unwrap();
    assert!(directory.needs_maintenance());
    assert!(directory.region_at(second).is_none());
    futures::executor::block_on(directory.maintain(|_| true)).unwrap();
    assert!(!directory.needs_maintenance());
    assert!(directory.region_at(second).is_some());
}

#[test]
fn regions_persist_when_chunks_change_inside_an_occupied_cell() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.load(160, 0);
    world.maintain();
    let route = world.route(0, 0);
    let unrelated = world.route(160, 0);
    world.load(31, 31);
    world.maintain();
    assert_eq!(world.route(31, 31), route);
    world.unload(0, 0);
    world.maintain();
    assert_eq!(world.route(31, 31), route);
    assert_eq!(world.route(160, 0), unrelated);
    assert_eq!(world.directory.snapshots().len(), 2);
}

#[test]
fn a_late_turn_does_not_pick_up_cells_added_to_the_same_region() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.maintain();
    let original = world.route(0, 0);
    let snapshot = world.directory.tick_route_snapshot();
    world.load(32, 0);
    world.maintain();
    assert_eq!(original, world.route(32, 0));

    let mut deferred = DeferredRegions::default();
    let late = world.directory.defer_regions_from_snapshot(
        &mut deferred,
        &std::iter::once(original).collect(),
        Some(&snapshot),
    );
    assert!(!late.contains_chunk(Vector2::new(0, 0)));
    assert!(late.contains_chunk(Vector2::new(32, 0)));
    assert!(!deferred.contains_chunk(Vector2::new(32, 0)));
}

#[test]
fn local_reach_requires_the_published_owner_and_no_pending_transfer() {
    let mut world = WorldRegions::default();
    world.load(-1, -1);
    world.load(32, 0);
    let member = RegionMember::Entity(42);
    let source = Vector2::new(-1, -1);
    let target = Vector2::new(32, 0);
    world.directory.add_member(member, || source);
    world.maintain();
    let near = world.route(-1, -1);
    let far = world.route(32, 0);
    let local = |route, min, max| world.directory.covers_member_area(route, member, min, max);
    assert!(local(near, Vector2::new(-64, -64), Vector2::new(31, 31)));
    assert!(!local(near, source, target));
    assert!(!local(far, source, source));
    world.directory.move_member(member, || target);
    assert!(!local(near, source, source));
    assert!(!local(far, target, target));
    world.maintain();
    assert!(local(far, target, target));
}

#[tokio::test]
async fn a_late_turn_keeps_its_cells_and_the_other_regions_deadline() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.load(256, 0);
    world.maintain();
    let slow = world.route(0, 0);
    let fast = world.route(256, 0);
    let start = std::time::Instant::now();
    let time = |offset| {
        let now = start + Duration::from_millis(offset);
        RegionTickTime {
            now,
            scheduled: now,
            interval: Duration::from_millis(50),
        }
    };
    assert!(world.directory.begin_tick(time(0)).await.is_empty());
    let mut skipped = world.directory.begin_tick(time(50)).await;
    let remaining = world
        .directory
        .defer_regions(&mut skipped, &std::iter::once(slow).collect());
    assert!(skipped.contains(slow) && !remaining.contains(slow));
    assert!(!skipped.contains(fast) && remaining.contains(fast));
    assert!(!remaining.contains_chunk(Vector2::new(0, 0)));
    assert!(remaining.contains_chunk(Vector2::new(256, 0)));
    let early = world.directory.begin_tick(time(75)).await;
    assert!(early.contains(slow) && early.contains(fast));
    assert!(world.directory.begin_tick(time(100)).await.is_empty());
}

#[test]
fn chunk_routes_keep_the_source_region_until_a_move_is_published() {
    let mut world = WorldRegions::default();
    let source = Vector2::new(0, 0);
    let target = Vector2::new(256, 0);
    let member = RegionMember::Entity(42);
    world.load(0, 0);
    world.load(256, 0);
    world.directory.add_member(member, || source);
    world.maintain();
    world.directory.move_member(member, || target);
    let routes = world.directory.routes_for_chunks([target, target]).unwrap();
    assert_eq!(routes.len(), 2);
    assert!(routes.contains(&world.route(0, 0)));
    assert!(routes.contains(&world.route(256, 0)));
    assert!(
        world
            .directory
            .routes_for_chunks([Vector2::new(-512, 0)])
            .is_none()
    );
    world.maintain();
    assert_eq!(
        world.directory.routes_for_chunks([target, target]),
        Some(vec![world.route(256, 0)])
    );
}

#[test]
fn only_nearby_transfers_need_their_source_region() {
    use pumpkin_util::math::vector3::Vector3;

    let mut world = WorldRegions::default();
    let source = Vector2::new(0, 0);
    let target = Vector2::new(-160, 0);
    let other = Vector2::new(256, 0);
    let member = RegionMember::Entity(42);
    let player = RegionMember::Player(12);
    for chunk in [source, target, other] {
        world.load(chunk.x, chunk.y);
    }
    world.directory.add_member(member, || source);
    world.directory.add_member(player, || other);
    world.maintain();
    let original = world.route(0, 0);
    let local = world.route(256, 0);
    let body = |chunk: ChunkPos| {
        let x = f64::from(chunk.x) * 16.0;
        BoundingBox::new(
            Vector3::new(x - 0.5, 64.0, 0.0),
            Vector3::new(x + 0.5, 65.0, 1.0),
        )
    };
    let directory = &world.directory;
    directory.move_member_with_bounds(member, || (target, Some(body(target))));
    assert_eq!(directory.routes_in_area(other, other), [local]);
    assert_eq!(directory.routes_for_chunks([other]), Some(vec![local]));
    assert!(directory.covers_member_area(local, player, other, other));

    // Half the entity is still visible across the cell boundary.
    let edge = Vector2::new(target.x - 1, 0);
    assert!(directory.routes_in_area(edge, edge).contains(&original));
    directory.move_member(member, || target);
    assert!(directory.routes_in_area(other, other).contains(&original));
    directory.move_member_with_bounds(member, || (other, Some(body(other))));
    assert!(!directory.routes_in_area(target, target).contains(&original));
    assert!(
        directory
            .routes_for_chunks([other])
            .unwrap()
            .contains(&original)
    );
    assert!(!directory.covers_member_area(local, player, other, other));

    // A resize can reach the old destination without another chunk change.
    directory.update_member_bounds(member, &body(target).minmax(&body(other)));
    assert!(directory.routes_in_area(target, target).contains(&original));
    directory.remove_member(member);
    assert_eq!(directory.routes_in_area(other, other), [local]);
}

#[test]
fn batch_routes_follow_merges_splits_and_unloads() {
    let mut world = WorldRegions::default();
    let left = Vector2::new(0, 0);
    let right = Vector2::new(64, 0);
    let mut routes = FxHashMap::default();
    routes.insert(left, None);
    routes.insert(right, None);
    world.load(0, 0);
    world.load(64, 0);
    world.maintain();
    world.directory.resolve_routes(&mut routes);
    assert_ne!(routes[&left], routes[&right]);
    world.load(32, 0);
    world.maintain();
    world.directory.resolve_routes(&mut routes);
    assert_eq!(routes[&left], Some(world.route(0, 0)));
    assert_eq!(routes[&left], routes[&right]);
    world.unload(32, 0);
    world.maintain();
    world.directory.resolve_routes(&mut routes);
    assert_ne!(routes[&left], routes[&right]);
    world.unload(64, 0);
    world.maintain();
    world.directory.resolve_routes(&mut routes);
    assert_eq!(routes[&right], None);
    assert_eq!(routes[&left], Some(world.route(0, 0)));
}

#[test]
fn adjacent_and_diagonal_cells_merge_across_negative_boundaries() {
    let mut world = WorldRegions::default();
    world.load(-33, -33);
    world.load(0, 0);
    world.maintain();
    let left = world.route(-33, -33);
    let right = world.route(0, 0);
    assert_ne!(left, right);
    world.load(-1, -1);
    world.maintain();
    let merged = world.route(0, 0);
    assert_eq!(world.route(-33, -33), merged);
    assert_eq!(world.route(-1, -1), merged);
    assert!(!world.directory.is_current(left));
    assert!(!world.directory.is_current(right));
    assert_eq!(
        world.directory.snapshots()[0].cells,
        [
            Vector2::new(-2, -2),
            Vector2::new(-1, -1),
            Vector2::new(0, 0)
        ]
    );
}

#[tokio::test]
async fn removing_a_bridge_splits_membership_and_revokes_parked_operations() {
    let mut world = WorldRegions::default();
    for x in [0, 32, 64, 256] {
        world.load(x, 0);
    }
    world
        .directory
        .add_member(RegionMember::Entity(7), || Vector2::new(0, 0));
    world
        .directory
        .add_member(RegionMember::Player(7), || Vector2::new(64, 0));
    world.maintain();
    let original = world.route(0, 0);
    let unrelated = world.route(256, 0);
    let owner = world.owner(original);
    let session = owner.begin(original).await.unwrap();
    world.unload(32, 0);
    world.maintain();
    assert!(!world.directory.is_current(original));
    assert!(matches!(
        session.step(None, |(), _| ()),
        Err(SchedulerError::Stopped)
    ));
    let left = world.route(0, 0);
    let right = world.route(64, 0);
    assert_ne!(left, right);
    assert_eq!(world.route(256, 0), unrelated);
    assert_eq!(
        world.directory.region_for_member(RegionMember::Entity(7)),
        Some(left)
    );
    assert_eq!(
        world.directory.region_for_member(RegionMember::Player(7)),
        Some(right)
    );
}

#[test]
fn shrinking_a_connected_region_preserves_its_owner() {
    let mut world = WorldRegions::default();
    for x in [0, 32, 64] {
        world.load(x, 0);
    }
    world.maintain();
    let original = world.route(0, 0);
    let chunks = [Vector2::new(0, 0), Vector2::new(64, 0)];
    let revision = world.directory.revision();
    assert!(world.directory.covers_chunks(original, chunks));
    world.unload(64, 0);
    world.maintain();
    assert_ne!(world.directory.revision(), revision);
    assert!(!world.directory.covers_chunks(original, chunks));
    assert_eq!(world.route(0, 0), original);
    assert_eq!(world.route(32, 0), original);
    assert!(world.directory.region_at(Vector2::new(64, 0)).is_none());
}

#[test]
fn entity_and_player_registrations_keep_unloaded_cells_owned() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    let entity = RegionMember::Entity(1);
    let player = RegionMember::Player(1);
    world.directory.add_member(entity, || Vector2::new(0, 0));
    world.directory.add_member(player, || Vector2::new(0, 0));
    world.maintain();
    let original = world.route(0, 0);
    world.unload(0, 0);
    world.maintain();
    assert_eq!(world.route(0, 0), original);
    let snapshot = &world.directory.snapshots()[0];
    assert!(snapshot.loaded_chunks.is_empty());
    assert_eq!(snapshot.entities, [1]);
    assert_eq!(snapshot.players, [1]);
    world.directory.remove_member(entity);
    world.directory.remove_member(player);
    world.maintain();
    assert!(world.directory.snapshots().is_empty());
    assert!(!world.directory.is_current(original));
}

#[test]
fn membership_updates_coalesce_and_movement_cannot_restore_a_removed_member() {
    let world = WorldRegions::default();
    let member = RegionMember::Entity(42);
    world.directory.add_member(member, || Vector2::new(0, 0));
    world.maintain();
    let original = world.route(0, 0);
    world.directory.move_member(member, || Vector2::new(200, 0));
    assert!(world.directory.region_for_member(member).is_none());
    world.directory.move_member(member, || Vector2::new(400, 0));
    world.maintain();
    assert_eq!(
        world.directory.region_for_member(member),
        Some(world.route(400, 0))
    );
    assert!(world.directory.region_at(Vector2::new(200, 0)).is_none());
    assert!(!world.directory.is_current(original));
    world.directory.remove_member(member);
    world.directory.move_member(member, || Vector2::new(600, 0));
    world.maintain();
    assert!(world.directory.region_for_member(member).is_none());
    assert!(world.directory.snapshots().is_empty());
    world.directory.add_member(member, || Vector2::new(800, 0));
    world.directory.remove_member(member);
    world.directory.add_member(member, || Vector2::new(-800, 0));
    world.maintain();
    assert_eq!(
        world.directory.region_for_member(member),
        Some(world.route(-800, 0))
    );
    assert_eq!(world.directory.snapshots().len(), 1);
}

#[test]
fn existing_regions_can_route_new_members_before_snapshot_publication() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.load(192, 0);
    world.maintain();
    let member = RegionMember::Entity(42);
    let source = world.route(0, 0);
    let target = world.route(192, 0);
    world.directory.add_member(member, || Vector2::new(0, 0));
    assert_eq!(world.directory.region_for_member(member), Some(source));
    assert!(
        world
            .directory
            .snapshots()
            .iter()
            .all(|snapshot| snapshot.entities.is_empty())
    );
    world.directory.move_member(member, || Vector2::new(192, 0));
    assert_eq!(world.directory.region_for_member(member), Some(target));
    world.maintain();
    let snapshot = world
        .directory
        .snapshots()
        .into_iter()
        .find(|snapshot| snapshot.route == target)
        .unwrap();
    assert_eq!(snapshot.entities, [42]);
    world.directory.remove_member(member);
    assert!(world.directory.region_for_member(member).is_none());
}

#[test]
fn delayed_notifications_read_the_current_position() {
    use crossbeam::atomic::AtomicCell;
    let world = WorldRegions::default();
    let member = RegionMember::Entity(42);
    let position = AtomicCell::new(Vector2::new(0, 0));
    let registration = || position.load();
    position.store(Vector2::new(200, 0));
    world.directory.move_member(member, || position.load());
    world.directory.add_member(member, registration);
    world.maintain();
    assert_eq!(
        world.directory.region_for_member(member),
        Some(world.route(200, 0))
    );
    let delayed_move = || position.load();
    position.store(Vector2::new(400, 0));
    world.directory.move_member(member, || position.load());
    world.directory.move_member(member, delayed_move);
    world.maintain();
    assert_eq!(
        world.directory.region_for_member(member),
        Some(world.route(400, 0))
    );
    assert!(world.directory.region_at(Vector2::new(200, 0)).is_none());
}

#[test]
fn one_batch_can_split_one_region_and_merge_its_fragment_with_another() {
    let mut world = WorldRegions::default();
    for (x, z) in [(0, 0), (32, 0), (64, 0), (96, 0), (96, 64), (256, 256)] {
        world.load(x, z);
    }
    world.maintain();
    let first = world.route(0, 0);
    let second = world.route(96, 64);
    let unrelated = world.route(256, 256);
    world.unload(32, 0);
    world.load(64, 32);
    world.maintain();
    assert_ne!(world.route(0, 0), world.route(64, 0));
    assert_eq!(world.route(64, 0), world.route(96, 64));
    assert_eq!(world.route(256, 256), unrelated);
    assert!(!world.directory.is_current(first));
    assert!(!world.directory.is_current(second));
    assert_eq!(world.directory.snapshots().len(), 3);
}

#[test]
fn notifications_use_the_current_cache_state_and_closed_directories_reject_updates() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.unload(0, 0);
    world.load(0, 0);
    world.maintain();
    let original = world.route(0, 0);
    let snapshot = world.directory.snapshots();
    let owner = world.owner(original);
    world.directory.close();
    assert!(!owner.is_active());
    assert!(!world.directory.is_current(original));
    world
        .directory
        .add_member(RegionMember::Player(1), || Vector2::new(0, 0));
    assert!(matches!(
        futures::executor::block_on(world.directory.maintain(|_| true)),
        Err(SchedulerError::Stopped)
    ));
    assert!(
        world
            .directory
            .region_for_member(RegionMember::Player(1))
            .is_none()
    );
    assert!(world.directory.snapshots().is_empty());
    assert_eq!(snapshot[0].loaded_chunks, [Vector2::new(0, 0)]);
}

#[test]
fn merge_waits_for_state_steps_without_holding_the_directory_lock() {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.load(64, 0);
    world.maintain();
    let original = world.route(0, 0);
    let owner = world.owner(original);
    world.load(32, 0);
    let (entered, started) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    std::thread::scope(|threads| {
        let world = &world;
        let step = threads.spawn(move || {
            owner
                .step(original, None, |(), _| {
                    entered.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(5)).unwrap();
                    assert!(!world.directory.is_current(original));
                    assert!(world.directory.region_at(Vector2::new(0, 0)).is_none());
                })
                .unwrap();
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let update = threads.spawn(|| world.maintain());
        let deadline = Instant::now() + Duration::from_secs(5);
        while world.directory.is_current(original) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        release.send(()).unwrap();
        step.join().unwrap();
        update.join().unwrap();
    });
    assert_eq!(world.route(0, 0), world.route(64, 0));
}

#[tokio::test]
async fn cancelled_merge_resumes_before_publishing_replacement_owners() {
    use std::{sync::mpsc, time::Duration};
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.load(64, 0);
    world.maintain();
    let original = world.route(0, 0);
    let snapshot = world.directory.tick_route_snapshot();
    let owner = world.directory.owner(original).unwrap();
    let session = owner.begin(original).await.unwrap();
    let context = session.context();
    let (started, ready) = futures::channel::oneshot::channel();
    let (release, wait) = mpsc::channel();
    let job = std::thread::spawn(move || {
        owner
            .invoke(&context, || {
                let _ = started.send(());
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            })
            .unwrap();
    });
    ready.await.unwrap();
    world.load(32, 0);
    let mut update = Box::pin(world.directory.maintain(|pos| world.loaded.contains(&pos)));
    let pending = futures::poll!(&mut update).is_pending();
    let unpublished = world.directory.region_at(Vector2::new(0, 0)).is_none();
    drop(update);
    assert!(world.directory.needs_maintenance());
    release.send(()).unwrap();
    job.join().unwrap();
    world.maintain();
    assert!(!world.directory.needs_maintenance());
    assert!(pending);
    assert!(unpublished);
    assert_ne!(world.route(0, 0), original);
    assert_eq!(world.route(0, 0), world.route(64, 0));
    let mut deferred = DeferredRegions::default();
    let late = world.directory.defer_regions_from_snapshot(
        &mut deferred,
        &std::iter::once(original).collect(),
        Some(&snapshot),
    );
    assert!(deferred.contains(world.route(0, 0)));
    assert!(!late.contains_chunk(Vector2::new(0, 0)));
    assert!(late.contains_chunk(Vector2::new(64, 0)));
    assert!(matches!(
        session.step(None, |(), _| ()),
        Err(SchedulerError::Stopped)
    ));
}

#[tokio::test]
async fn repeated_close_still_waits_for_running_gameplay() {
    use std::{sync::mpsc, time::Duration};
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.maintain();
    let route = world.route(0, 0);
    let owner = world.directory.owner(route).unwrap();
    let session = owner.begin(route).await.unwrap();
    let context = session.context();
    let (started, ready) = futures::channel::oneshot::channel();
    let (release, wait) = mpsc::channel();
    let job = std::thread::spawn(move || {
        owner
            .invoke(&context, || {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            })
            .unwrap();
    });
    ready.await.unwrap();
    world.directory.close();
    let mut closing = std::pin::pin!(world.directory.close_and_wait());
    let pending = futures::poll!(&mut closing).is_pending();
    release.send(()).unwrap();
    job.join().unwrap();
    assert!(pending, "a repeated close lost the running invocation");
    closing.await.unwrap();
}

#[tokio::test]
async fn a_region_cannot_close_its_own_directory() -> Result<(), SchedulerError> {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.maintain();
    let route = world.route(0, 0);
    let owner = world.owner(route);
    let result = owner.run(route, |_| world.directory.close_and_wait()).await;
    assert!(matches!(result, Err(SchedulerError::RegionBusy { .. })));
    assert!(!world.directory.is_closed());
    assert_eq!(world.route(0, 0), route);
    world.directory.close_and_wait().await
}

#[tokio::test]
async fn foreign_maintenance_is_rejected_before_consuming_members_and_chunks()
-> Result<(), SchedulerError> {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.maintain();
    let local = world.owner(world.route(0, 0));
    let other = RegionOwner::new(next_region_route()?, ());
    let held = local.begin(local.route()).await?;
    let caller = other.begin(other.route()).await?;
    let member = RegionMember::Entity(4001);
    world.directory.add_member(member, || Vector2::new(0, 0));
    world.load(160, 0);

    let result = {
        let mut waiting = std::pin::pin!(
            held.context()
                .scope(other.run(other.route(), |_| async { Ok(()) }))
        );
        assert!(futures::poll!(&mut waiting).is_pending());
        caller
            .context()
            .scope(world.directory.maintain(|_| true))
            .await
    };
    assert!(matches!(result, Err(SchedulerError::RegionBusy { .. })));
    assert!(!world.directory.is_closed());
    assert_eq!(world.directory.published_region_for_member(member), None);
    assert!(world.directory.region_at(Vector2::new(160, 0)).is_none());
    drop(held);
    world.maintain();
    assert_eq!(
        world.directory.published_region_for_member(member),
        Some(local.route())
    );
    assert_ne!(world.route(160, 0), local.route());
    Ok(())
}

#[tokio::test]
async fn cancelled_membership_publication_retries_after_both_owners_finish() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.load(160, 0);
    let member = RegionMember::Entity(4001);
    world.directory.add_member(member, || Vector2::new(0, 0));
    world.maintain();
    let source = world.route(0, 0);
    let destination = world.route(160, 0);
    let source_owner = world.owner(source);
    let destination_owner = world.owner(destination);
    let source_session = source_owner.begin(source).await.unwrap();
    let destination_session = destination_owner.begin(destination).await.unwrap();
    world.directory.move_member(member, || Vector2::new(160, 0));
    let routes = world
        .directory
        .routes_in_area(Vector2::new(160, 0), Vector2::new(160, 0));
    assert!(routes.contains(&source));
    assert!(routes.contains(&destination));
    let mut publish = Box::pin(world.directory.maintain(|pos| world.loaded.contains(&pos)));
    assert!(futures::poll!(&mut publish).is_pending());
    assert_eq!(
        world.directory.published_region_for_member(member),
        Some(source)
    );
    drop(publish);
    drop(source_session);
    let mut publish = Box::pin(world.directory.maintain(|pos| world.loaded.contains(&pos)));
    assert!(futures::poll!(&mut publish).is_pending());
    assert_eq!(
        world.directory.published_region_for_member(member),
        Some(source)
    );
    drop(publish);
    assert!(world.directory.needs_maintenance());
    drop(destination_session);
    world.maintain();
    assert!(!world.directory.needs_maintenance());
    assert_eq!(
        world.directory.published_region_for_member(member),
        Some(destination)
    );
    assert_eq!(
        world
            .directory
            .routes_in_area(Vector2::new(160, 0), Vector2::new(160, 0)),
        [destination]
    );
}

#[tokio::test]
async fn closing_owner_cannot_wait_on_its_own_maintenance() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.maintain();
    let route = world.route(0, 0);
    let owner = world.owner(route);
    let session = owner.begin(route).await.unwrap();
    let maintenance = world.directory.maintenance.lock().await;
    world.directory.close();
    let result = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        session.context().scope(world.directory.maintain(|_| false)),
    )
    .await;
    assert!(matches!(result, Ok(Err(SchedulerError::RegionBusy { .. }))));
    drop(maintenance);
    drop(session);
}

#[tokio::test]
async fn external_requests_wait_for_gameplay_and_observe_shutdown() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.directory.maintain(|_| true).await.unwrap();
    let route = world.route(0, 0);
    let scheduler = world.directory.scheduler(route).unwrap();
    let owner = world.owner(route);
    let turn = owner.begin(route).await.unwrap();
    let mut request = std::pin::pin!(scheduler.run(64, |_| async { Ok(()) }));
    assert!(futures::poll!(&mut request).is_pending());
    assert!(scheduler.retained_bytes() >= 64);
    drop(turn);
    request.await.unwrap();
    assert_eq!(scheduler.retained_bytes(), 0);
    assert_eq!(owner.completed_operations(), 2);

    let turn = owner.begin(route).await.unwrap();
    let mut request = std::pin::pin!(scheduler.run(64, |_| async { Ok(()) }));
    assert!(futures::poll!(&mut request).is_pending());
    world.directory.close();
    assert!(matches!(request.await, Err(SchedulerError::Stopped)));
    assert_eq!(scheduler.retained_bytes(), 0);
    drop(turn);
}

#[tokio::test]
async fn cancelling_a_waiting_request_returns_its_queue_slot() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.directory.maintain(|_| true).await.unwrap();
    let route = world.route(0, 0);
    let scheduler = world.directory.scheduler(route).unwrap();
    let _turn = world.owner(route).begin(route).await.unwrap();
    let mut requests = Vec::new();
    for _ in 0..128 {
        let mut request = Box::pin(scheduler.run(1, |_| async { Ok(()) }));
        assert!(futures::poll!(&mut request).is_pending());
        requests.push(request);
    }
    assert!(matches!(
        scheduler.run(1, |_| async { Ok(()) }).await,
        Err(SchedulerError::QueueFull { .. })
    ));
    drop(requests);
    assert_eq!(scheduler.retained_bytes(), 0);
    assert!(matches!(
        scheduler.run(usize::MAX, |_| async { Ok(()) }).await,
        Err(SchedulerError::QueueBytesFull { .. })
    ));
}

#[tokio::test]
async fn a_delayed_region_resumes_without_replaying_other_regions_ticks() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.load(256, 0);
    world.directory.maintain(|_| true).await.unwrap();
    let near = world.route(0, 0);
    let far = world.route(256, 0);
    let base = std::time::Instant::now();
    let pulse = |scheduled, now, interval| {
        world.directory.begin_tick(RegionTickTime {
            scheduled: base + Duration::from_millis(scheduled),
            now: base + Duration::from_millis(now),
            interval: Duration::from_millis(interval),
        })
    };
    let held = world.owner(near).begin(near).await.unwrap();
    let deferred = pulse(0, 0, 50).await;
    assert!(deferred.contains(near));
    assert!(!deferred.contains(far));
    drop(held);
    assert!(pulse(50, 150, 50).await.is_empty());
    let catch_up = pulse(100, 150, 50).await;
    assert!(catch_up.contains(near));
    assert!(!catch_up.contains(far));
    assert!(pulse(150, 150, 50).await.contains(near));
    assert!(pulse(200, 200, 50).await.is_empty());
    assert!(pulse(225, 225, 25).await.is_empty());
    let held = world.owner(near).begin(near).await.unwrap();
    assert!(pulse(250, 250, 25).await.contains(near));
    drop(held);
    assert!(pulse(275, 276, 25).await.is_empty());
    assert!(pulse(300, 300, 25).await.is_empty());

    let held = world.owner(near).begin(near).await.unwrap();
    let mut tick = std::pin::pin!(pulse(325, 325, 25));
    assert!(futures::poll!(&mut tick).is_pending());
    drop(held);
    let next = world.owner(near).begin(near).await.unwrap();
    assert!(tick.await.is_empty());
    drop(next);
}

#[test]
fn closing_forgets_the_previous_tick_snapshot() {
    let mut world = WorldRegions::default();
    world.load(0, 0);
    world.maintain();
    let pos = Vector2::new(0, 0);
    let tick = world.directory.tick_route_snapshot();
    let route = world.route(0, 0);
    world.directory.close();
    assert_eq!(tick.region_at(pos), Some(route));
    assert_eq!(world.directory.tick_route_snapshot().region_at(pos), None);
}

#[test]
fn a_body_in_an_empty_cell_still_requires_its_merged_source() {
    let mut world = WorldRegions::default();
    let member = RegionMember::Entity(7);
    world.load(0, 0);
    world.load(32, 0);
    world.directory.add_member(member, || Vector2::new(0, 0));
    world.maintain();
    let source = world.route(0, 0);
    assert_eq!(world.route(32, 0), source);
    world.directory.move_member(member, || Vector2::new(63, 0));
    let edge = Vector2::new(64, 0);
    assert_eq!(world.directory.routes_in_area(edge, edge), [source]);
}

#[tokio::test]
async fn a_foreign_region_cannot_start_an_irreversible_drain() -> Result<(), SchedulerError> {
    let mut source = WorldRegions::default();
    let mut target = WorldRegions::default();
    for world in [&mut source, &mut target] {
        world.load(0, 0);
        world.maintain();
    }
    let route = source.route(0, 0);
    let other = target.route(0, 0);
    let result = source
        .owner(route)
        .run(route, |_| target.directory.close_and_wait())
        .await;
    assert!(matches!(result, Err(SchedulerError::RegionBusy { .. })));
    assert_eq!(target.route(0, 0), other);
    assert!(!target.directory.is_closed());
    target.directory.close_and_wait().await
}

#[tokio::test]
async fn a_moving_member_cannot_hide_a_retiring_source() {
    let mut world = WorldRegions::default();
    let member = RegionMember::Entity(7);
    for x in [0, 64, 320] {
        world.load(x, 0);
    }
    world.directory.add_member(member, || Vector2::new(0, 0));
    world.maintain();
    let source = world.route(0, 0);
    let owner = world.owner(source);
    let session = owner.begin(source).await.unwrap();
    let retained = session.context().retain().unwrap();
    world.load(32, 0);
    let mut merge = std::pin::pin!(world.directory.maintain(|pos| world.loaded.contains(&pos)));
    assert!(futures::poll!(&mut merge).is_pending());
    let target = Vector2::new(320, 0);
    world.directory.move_member(member, || target);
    assert!(world.directory.routes_for_chunks([target]).is_none());
    assert!(world.directory.owners_in_area(target, target).is_none());
    assert!(
        world
            .directory
            .routes_in_area(target, target)
            .contains(&source)
    );
    drop(retained);
    merge.await.unwrap();
}
