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
        self.directory.directory.read().unwrap().regions[&route.id]
            .owner
            .clone()
    }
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
    world.unload(64, 0);
    world.maintain();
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
    release.send(()).unwrap();
    job.join().unwrap();
    world.maintain();
    assert!(pending);
    assert!(unpublished);
    assert_ne!(world.route(0, 0), original);
    assert_eq!(world.route(0, 0), world.route(64, 0));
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
    closing.await;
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
    drop(destination_session);
    world.maintain();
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
