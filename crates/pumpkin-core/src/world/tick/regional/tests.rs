use super::super::entity::EntityPhase;
use super::*;
use super::{chunks::ChunkWork, entities::LocalEntityTicks, gameplay::PendingLightning};
use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::{
    block::entities::BlockEntity, entity::ai::test_support, world::tests::set_test_ticket,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::ChunkData;
use std::{sync::atomic::AtomicUsize, time::Duration};

struct Counter {
    pos: BlockPos,
    calls: AtomicUsize,
    started: tokio::sync::Notify,
}

impl Counter {
    async fn wait_for(&self, expected: usize) {
        while self.calls.load(Ordering::Acquire) < expected {
            self.started.notified().await;
        }
        assert_eq!(self.calls.load(Ordering::Acquire), expected);
    }
}

impl BlockEntity for Counter {
    fn write_nbt(&self, _: &mut NbtCompound) {}
    fn from_nbt(_: &NbtCompound, pos: BlockPos) -> Self {
        Self {
            pos,
            calls: AtomicUsize::new(0),
            started: tokio::sync::Notify::new(),
        }
    }
    fn resource_location(&self) -> &'static str {
        "test:counter"
    }
    fn get_position(&self) -> BlockPos {
        self.pos
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn is_ticking(&self) -> bool {
        true
    }
    fn tick(&self, world: &Arc<World>) {
        let route = world
            .regions()
            .region_at(self.pos.chunk_position())
            .unwrap();
        assert!(RegionContext::current().unwrap().contains_route(route));
        self.calls.fetch_add(1, Ordering::Release);
        self.started.notify_one();
    }
}

struct ReplaceAtTick {
    entity: crate::entity::Entity,
    replacement: Arc<Counter>,
}
impl EntityBase for ReplaceAtTick {
    fn get_entity(&self) -> &crate::entity::Entity {
        &self.entity
    }
    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }
    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
    fn tick(&self, _: &dyn EntityBase, _: &Server) {
        let world = self.entity.world.load_full();
        world.remove_block_entity(&self.replacement.pos);
        world.add_block_entity(self.replacement.clone());
    }
}

#[test]
fn equal_turns_split_across_workers_without_exceeding_the_job_limit() {
    let mut work = [(0, 1); 101];
    assert_eq!(super::uniform_job_size(&work, 4, |&n| n), Some(13));
    assert_eq!(super::uniform_job_size(&work, 4, |_| 32), Some(8));
    assert_eq!(super::uniform_job_size(&work, 4, |_| 300), Some(1));
    work[100].1 = 32;
    assert_eq!(super::uniform_job_size(&work, 4, |&n| n), None);
}

#[test]
fn a_large_region_gets_its_own_job() {
    let mut work = [(0, 1), (1, 1), (2, 64), (3, 1), (4, 2)];
    let jobs = super::local_jobs(&mut work, 2, |&count| count);
    assert_eq!(
        jobs.iter().map(|job| job.len()).collect::<Vec<_>>(),
        [2, 1, 2]
    );
    assert_eq!(jobs[1][0].0, 2);
}

fn load_distant_chunks(world: &World) -> [Vector2<i32>; 2] {
    let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
    for pos in chunks {
        world
            .level
            .loaded_chunks
            .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
    }
    chunks
}

async fn tick_work<const N: usize>(
    world: &Arc<World>,
    server: &Arc<Server>,
    chunks: [Vector2<i32>; N],
    players: &[Arc<Player>],
) -> Result<TickWork, Box<dyn std::error::Error>> {
    world.level.maintain_regions_for(chunks).await?;
    let entities = world.prepare_entity_ticks(server, players, chunks.into_iter().collect());
    Ok(TickWork {
        regions: super::super::EntityRegions::get(world, &entities)
            .ok_or("Missing entity groups")?,
        entities: Arc::new(entities),
        tracking: world
            .entity_tracker
            .tracking_groups(world, &super::super::TickingChunks::default())
            .ok_or("Missing tracking groups")?,
        server: server.clone(),
        ring: FxHashMap::default(),
        first_turns: Vec::new(),
    })
}

#[tokio::test]
async fn an_ordered_retry_rechecks_the_fuse_before_skipping_local_turns()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::EntityRegions;
    use crate::entity::tnt::TNTEntity;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let cow = spawn_cow(&world, 4104., 8.);
    let tnt = TNTEntity::primed(&world, &BlockPos::new(8, 64, 8), 1, None);
    assert!(world.add_entity_silent(tnt.clone()));
    let mut work = tick_work(&world, &server, chunks, &[]).await?;
    assert!(
        work.groups(&world, &[], &DeferredRegions::default())
            .is_none()
    );
    let retry = world.prepare_entity_ticks(&server, &[], chunks.into_iter().collect());
    assert!(EntityRegions::for_local_turns(&world, &retry, &server).is_none());
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 0);

    let mut tag = NbtCompound::new();
    tag.put_short("fuse", 80);
    tnt.read_custom_nbt(&tag);
    let regions = EntityRegions::for_local_turns(&world, &retry, &server)
        .ok_or("A longer fuse should allow local turns again")?;
    assert!(Arc::ptr_eq(&work.regions, &regions));
    world
        .tick_entity_groups(Arc::new(retry), server.clone())
        .await?;
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_partial_turn_excludes_a_previous_world_wide_dependency()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::EntityRegions;
    use crate::entity::tnt::TNTEntity;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let cow = spawn_cow(&world, 4104., 8.);
    let tnt = TNTEntity::primed(&world, &BlockPos::new(8, 64, 8), 1, None);
    assert!(world.add_entity_silent(tnt));
    let mut work = tick_work(&world, &server, chunks, &[]).await?;
    assert!(
        work.groups(&world, &[], &DeferredRegions::default())
            .is_none()
    );
    let partial = world.prepare_entity_ticks(&server, &[], std::iter::once(chunks[1]).collect());
    let local =
        EntityRegions::for_local_turns(&world, &partial, &server).ok_or("Missing cow group")?;
    assert!(!Arc::ptr_eq(&work.regions, &local));
    world
        .tick_entity_groups(Arc::new(partial), server.clone())
        .await?;
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

async fn local_entity_turn(
    world: &Arc<World>,
    server: &Arc<Server>,
    chunks: [Vector2<i32>; 2],
    players: &[Arc<Player>],
) -> Result<(Arc<TickWork>, RegionRoute, LocalEntityTicks), Box<dyn std::error::Error>> {
    let mut work = tick_work(world, server, chunks, players).await?;
    let mut groups = work
        .groups(world, players, &DeferredRegions::default())
        .ok_or("Missing tick groups")?;
    let (index, turn) = groups.local.pop().ok_or("Missing local turn")?;
    Ok((Arc::new(work), groups.routes[index][0], turn))
}

#[tokio::test]
async fn an_untracked_marker_stays_with_its_unfinished_turn()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, marker::MarkerEntity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let marker = MarkerEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8., 64., 8.),
        &EntityType::MARKER,
    ));
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(4., 64., 8.),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(marker.clone()));
    assert!(world.add_entity_silent(cow));
    let id = marker.get_entity().entity_id;
    assert!(!world.entity_tracker.has_entity_with_id(id));
    let (work, route, _) = local_entity_turn(&world, &server, chunks, &[]).await?;
    let mut ticks = RegionalTicks::default();
    let (finish, wait) = tokio::sync::oneshot::channel();
    ticks
        .submit(
            Some(world.regions().tick_route_snapshot()),
            std::iter::once(vec![route]),
            Instant::now(),
            |turns| async move {
                wait.await.unwrap();
                turns[0].complete();
                Ok(())
            },
        )
        .await?;
    ticks.frames[0].keep_pending_entities(&work);
    marker.get_entity().set_pos(Vector3::new(4104., 64., 8.));
    assert!(ticks.pending_turns(&world).entities.contains(&id));
    finish.send(()).unwrap();
    ticks.reap(None).await?;
    assert!(!ticks.pending_turns(&world).entities.contains(&id));
    server.shutdown().await;
    Ok(())
}

struct PauseAtTick {
    entity: crate::entity::Entity,
    started: tokio::sync::Notify,
    resume: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl EntityBase for PauseAtTick {
    fn get_entity(&self) -> &crate::entity::Entity {
        &self.entity
    }
    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }
    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
    fn tick(&self, _: &dyn EntityBase, _: &Server) {
        self.started.notify_one();
        self.resume
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
    }
}

#[tokio::test]
async fn retiring_an_active_group_resumes_at_the_next_entity()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = [Vector2::new(0, 0), Vector2::new(32, 0), Vector2::new(64, 0)];
    for pos in chunks {
        world
            .level
            .loaded_chunks
            .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
    }
    let (release, resume) = std::sync::mpsc::channel();
    let first = Arc::new(PauseAtTick {
        entity: Entity::new(
            world.clone(),
            Vector3::new(4., 64., 4.),
            &EntityType::ARMOR_STAND,
        ),
        started: tokio::sync::Notify::new(),
        resume: std::sync::Mutex::new(resume),
    });
    let second = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8., 64., 4.),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(first.clone()));
    assert!(world.add_entity_silent(second.clone()));
    world.level.maintain_regions_for(chunks).await?;
    assert_eq!(world.regions().routes().len(), 1);
    let entities = Arc::new(world.prepare_entity_ticks(&server, &[], chunks.into_iter().collect()));
    assert_eq!(entities.tickable.len(), 2);
    let work = world.run_entity_phase(&entities, &server, vec![0, 1], EntityPhase::Tick);
    let split = async {
        first.started.notified().await;
        world.level.loaded_chunks.remove(&chunks[1]);
        let mut maintenance = Box::pin(world.level.maintain_regions_for([chunks[1]]));
        assert!(futures::poll!(&mut maintenance).is_pending());
        drop(maintenance);
        release.send(()).unwrap();
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(6), async { tokio::join!(work, split) }).await?;
    result?;
    assert_eq!(world.regions().routes().len(), 2);
    for entity in [first.get_entity(), second.get_entity()] {
        assert_eq!(entity.tick_count.load(Ordering::Relaxed), 1);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_busy_registration_does_not_block_callbacks_in_a_new_distant_cell()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::{level::RandomTickSample, region::RegionMember};

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [busy, ready] = load_distant_chunks(&world);
    world.level.maintain_regions_for([busy, ready]).await?;
    let route = world.regions().region_at(busy).unwrap();
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let member = RegionMember::Entity(91);
    world.regions().add_member(member, || busy);
    let distant = Vector2::new(512, 0);
    world
        .level
        .insert_loaded_chunk(distant, ChunkData::empty_sync(distant.x, distant.y));
    world.try_maintain_regions()?;

    let mut data = TickData::default();
    for chunk in [ready, distant] {
        data.random_ticks.push(RandomTickSample {
            position: BlockPos::new(chunk.x * 16, 64, 1),
            tick_block: true,
            tick_fluid: false,
        });
    }
    let result = tokio::time::timeout(Duration::from_secs(1), world.chunk_callbacks(&data)).await;
    let pending = world.regions().published_region_for_member(member);
    drop(held);
    world.maintain_regions().await?;
    assert_eq!(pending, None);
    assert_eq!(
        world.regions().published_region_for_member(member),
        Some(route)
    );
    let grouped = result??;
    assert_eq!(grouped.batches.len(), 2);
    for chunk in [ready, distant] {
        let route = grouped.snapshot.region_at(chunk).unwrap();
        let (_, callbacks) = &grouped.batches[&route.id];
        assert_eq!(callbacks.len(), 1);
        assert_eq!(callbacks[0].chunk(), chunk);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_random_sample_in_an_unloaded_cell_cannot_restart_grouping()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::level::RandomTickSample;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let center = Vector2::new(0, 0);
    world
        .level
        .insert_loaded_chunk(center, ChunkData::empty_sync(0, 0));
    world.level.maintain_regions_for([center]).await?;
    let mut data = TickData::default();
    for x in [1, 4097, 2] {
        data.random_ticks.push(RandomTickSample {
            position: BlockPos::new(x, 64, 1),
            tick_block: true,
            tick_fluid: false,
        });
    }
    let result = world.chunk_callbacks(&data).await?;
    assert_eq!(result.batches.len(), 1);
    let (route, ticks) = result.batches.values().next().ok_or("No callbacks")?;
    assert_eq!(result.snapshot.region_at(center), Some(*route));
    assert_eq!(ticks.len(), 2);
    for (tick, expected) in ticks.iter().zip([1, 2]) {
        let ChunkTick::Random(sample) = tick else {
            return Err("Wrong callback".into());
        };
        assert_eq!(sample.position, BlockPos::new(expected, 64, 1));
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_merge_during_clock_selection_cannot_overtake_a_pending_turn()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = [
        Vector2::new(0, 0),
        Vector2::new(64, 0),
        Vector2::new(192, 0),
    ];
    for chunk in chunks {
        world
            .level
            .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    world.level.maintain_regions_for(chunks).await?;
    let snapshot = world.regions().tick_route_snapshot();
    let source = snapshot.region_at(chunks[0]).ok_or("Missing source")?;
    let mut ticks = RegionalTicks::default();
    let (finish, wait) = tokio::sync::oneshot::channel();
    ticks
        .submit(
            Some(snapshot),
            std::iter::once(TurnRoutes::Local(source)),
            Instant::now(),
            |turns| async move {
                wait.await.unwrap();
                turns[0].complete();
                Ok(())
            },
        )
        .await?;
    let pending = ticks.pending_turns(&world);
    let bridge = Vector2::new(32, 0);
    world
        .level
        .insert_loaded_chunk(bridge, ChunkData::empty_sync(32, 0));
    world.level.maintain_regions_for([bridge]).await?;
    assert_ne!(world.regions().region_at(bridge), Some(source));
    let now = Instant::now();
    let time = RegionTickTime {
        now,
        scheduled: now,
        interval: Duration::from_millis(50),
    };
    let skipped = world
        .regions()
        .begin_tick_with_turns(time, &pending.routes, &pending.origins)
        .await;
    finish.send(()).unwrap();
    ticks.reap(None).await?;
    assert!(skipped.contains_chunk(chunks[0]));
    assert!(skipped.contains_chunk(chunks[1]));
    assert!(!skipped.contains_chunk(chunks[2]));
    assert!(
        !ticks
            .begin_tick(&world, Some(time))
            .await?
            .contains_chunk(chunks[0])
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_merge_between_planning_and_dispatch_keeps_the_original_cells()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = [Vector2::new(0, 0), Vector2::new(64, 0)];
    for chunk in chunks {
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    world.level.maintain_regions_for(chunks).await?;
    let snapshot = world.regions().tick_route_snapshot();
    let source = snapshot
        .region_at(chunks[0])
        .ok_or("Missing original owner")?;
    let middle = Vector2::new(32, 0);
    world
        .level
        .loaded_chunks
        .insert(middle, ChunkData::empty_sync(32, 0));
    world.level.maintain_regions_for([middle]).await?;
    let merged = world
        .regions()
        .region_at(middle)
        .ok_or("Missing merged owner")?;
    assert_ne!(source, merged);
    let mut ticks = RegionalTicks::default();
    let (finish, wait) = tokio::sync::oneshot::channel();
    ticks
        .submit(
            Some(snapshot),
            std::iter::once(TurnRoutes::Local(source)),
            Instant::now(),
            |turns| async move {
                wait.await.unwrap();
                turns[0].complete();
                Ok(())
            },
        )
        .await?;
    let pending = ticks.pending_turns(&world);
    let mut skipped = DeferredRegions::default();
    let now = Instant::now();
    let time = RegionTickTime {
        now,
        scheduled: now,
        interval: Duration::from_millis(50),
    };
    let blocked = world
        .regions()
        .begin_tick_with_turns(time, &pending.routes, &pending.origins)
        .await;
    let late = ticks.frames[0].defer_unfinished_turns(&world, &mut skipped);
    assert!(blocked.contains_chunk(middle));
    finish.send(()).unwrap();
    ticks.reap(None).await?;
    assert_eq!(late.turns.len(), 1);
    assert!(skipped.contains_chunk(chunks[0]));
    assert!(!skipped.contains_chunk(chunks[1]));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_stale_entity_turn_finishes_a_cancelled_merge_before_retrying()
-> Result<(), Box<dyn std::error::Error>> {
    cancelled_entity_merge(false, false).await
}

#[tokio::test]
async fn a_merge_during_entity_planning_retries_only_unstarted_turns()
-> Result<(), Box<dyn std::error::Error>> {
    cancelled_entity_merge(true, false).await?;
    cancelled_entity_merge(true, true).await
}

async fn cancelled_entity_merge(
    planning: bool,
    unrelated: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = [Vector2::new(0, 0), Vector2::new(64, 0)];
    for chunk in chunks {
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    let cows = [4., 8.].map(|x| {
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64., 4.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        cow
    });
    let (work, route, mut turn) = local_entity_turn(&world, &server, chunks, &[]).await?;
    if unrelated {
        let far = Vector2::new(256, 0);
        world
            .level
            .loaded_chunks
            .insert(far, ChunkData::empty_sync(256, 0));
        world.level.maintain_regions_for([far]).await?;
    }
    world.publish_tick_members(&work.entities, &[0, 1]).await?;
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let callback = owner.enter(&held.context())?;
    let middle = Vector2::new(32, 0);
    world
        .level
        .loaded_chunks
        .insert(middle, ChunkData::empty_sync(32, 0));
    let mut merge = Box::pin(world.level.maintain_regions_for([middle]));
    assert!(futures::poll!(&mut merge).is_pending());
    drop(merge);
    assert_eq!(world.regions().routes().len(), usize::from(unrelated));
    assert_eq!(
        world
            .run_simulation(|world| world
                .try_shared_gameplay(42, |_, _| panic!("shared work reached retiring owners")))
            .await??,
        Some(42)
    );
    drop(callback);
    drop(held);
    assert!(!turn.try_run(&world, &work, route)?);
    let pending = turn.into_pending_batch(&work);
    tokio::time::timeout(Duration::from_secs(2), async {
        if planning {
            world
                .run_entity_phase(&work.entities, &server, pending.entities, EntityPhase::Tick)
                .await
        } else {
            pending.finish(world.clone(), work, &[route]).await
        }
    })
    .await??;
    let merged = world
        .regions()
        .region_at(middle)
        .ok_or("unpublished bridge")?;
    assert_eq!(world.regions().region_at(chunks[0]), Some(merged));
    for cow in cows {
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_split_does_not_tick_a_rider_whose_vehicle_is_outside_the_simulation_area()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    let border = Vector2::new(1, 0);
    world
        .level
        .loaded_chunks
        .insert(border, ChunkData::empty_sync(1, 0));
    let [vehicle, rider] = [16.1, 15.9].map(|x| -> Arc<dyn EntityBase> {
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64., 8.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        cow
    });
    assert!(
        vehicle
            .get_entity()
            .add_passenger_forced(vehicle.clone(), rider.clone())
    );
    rider.get_entity().set_pos(Vector3::new(15.9, 64., 8.));
    world
        .level
        .maintain_regions_for([near, border, far])
        .await?;
    *world.active_chunks.write().unwrap() = Arc::new([near, far].into_iter().collect());
    let mut skipped = DeferredRegions::default();
    let slow = world.regions().region_at(far).ok_or("missing far region")?;
    let _late = world
        .regions()
        .defer_regions(&mut skipped, &std::iter::once(slow).collect());
    let selection = Arc::new(EntitySelection::capture(&world, FxHashSet::default()));
    let active = selection.chunks(&world, &skipped);
    assert!(active.contains(rider.get_entity().chunk_pos.load()));
    assert!(!active.contains(vehicle.get_entity().chunk_pos.load()));
    world.tick_entities(&server, Arc::default(), active).await?;
    assert_eq!(vehicle.get_entity().tick_count.load(Ordering::Relaxed), 0);
    assert_eq!(rider.get_entity().tick_count.load(Ordering::Relaxed), 0);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_new_viewer_in_another_region_invalidates_a_single_owner_turn()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Local")?;
    player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    let cow = spawn_cow(&world, 4., 8.);
    let players = std::slice::from_ref(&player);
    let mut work = tick_work(&world, &server, [near], players).await?;
    let owner = world
        .regions()
        .single_region()
        .ok_or("Missing sole owner")?;

    // A player can see the cow before the directory publishes their first route.
    let (viewer, _viewer_peer) = test_support::java_sound_recipient(&server, &world, "Joining")?;
    let tracked = world
        .entity_tracker
        .get_tracked_entity(cow.get_entity().entity_id)
        .ok_or("Missing cow tracker")?;
    tracked.add_pairing(&viewer);
    let mut deferred = DeferredRegions::default();
    deferred.defer_player(viewer.entity_id(), None);
    assert!(work.groups(&world, players, &deferred).is_none());
    let mut groups = work
        .groups(&world, players, &DeferredRegions::default())
        .ok_or("The full turn can check viewers after movement")?;
    let (index, mut turn) = groups.local.pop().ok_or("Missing local turn")?;
    assert_eq!(groups.routes[index][0], owner);

    viewer.get_entity().set_pos(Vector3::new(4104., 64., 8.));
    cow.get_entity().set_pos(Vector3::new(4., 84., 8.));
    world.level.maintain_regions_for([far]).await?;
    assert!(!world.regions().is_only_region(owner));
    assert!(!turn.try_run(&world, &work, owner)?);
    assert!(tracked.is_seen_by(&viewer.gameprofile.id));
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 0);
    turn.into_pending_batch(&work)
        .finish(world.clone(), Arc::new(work), &[owner])
        .await?;
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
    assert!(!tracked.is_seen_by(&viewer.gameprofile.id));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_changed_player_view_defers_tracking_without_ticking_entities_twice()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
    player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(4., 64., 8.),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(cow.clone()));
    let (work, route, mut turn) =
        local_entity_turn(&world, &server, chunks, std::slice::from_ref(&player)).await?;

    let mut view = player.watched_section.load();
    view.center = chunks[1];
    player.watched_section.store(view);
    let velocity_dirty = &player.get_entity().velocity_dirty;
    velocity_dirty.store(true, Ordering::Relaxed);
    assert!(!turn.try_run(&world, &work, route)?);
    assert!(velocity_dirty.load(Ordering::Relaxed));
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);

    let pending = turn.into_pending_batch(&work);
    pending.finish(world.clone(), work, &[route]).await?;
    assert!(!velocity_dirty.load(Ordering::Relaxed));
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_leash_attached_after_planning_changes_the_first_mobs_turn()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{DelayedLeash, Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(4., 64., 8.),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(cow.clone()));
    let (work, route, mut turn) = local_entity_turn(&world, &server, chunks, &[]).await?;
    let owner = world.regions().owner(route)?;
    assert_eq!(
        work.first_turns[turn.entity_group],
        Some(owner.completed_operations())
    );
    let knot = BlockPos::new(chunks[1].x * 16 + 4, 64, 8);
    owner
        .try_run(|_| {
            *cow.get_entity().delayed_leash.lock().unwrap() = Some(DelayedLeash::Knot(knot));
        })?
        .ok_or("Cow's region was busy")?;

    assert!(!turn.try_run(&world, &work, route)?);
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 0);
    turn.into_pending_batch(&work)
        .finish(world.clone(), work, &[route])
        .await?;
    assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

struct MoveOnPush(crate::entity::Entity);

impl EntityBase for MoveOnPush {
    fn get_entity(&self) -> &crate::entity::Entity {
        &self.0
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn is_pushable(&self) -> bool {
        true
    }

    fn push(&self, player: &dyn EntityBase) {
        player
            .get_entity()
            .set_pos(pumpkin_util::math::vector3::Vector3::new(4104., 64., 8.));
    }
}

#[tokio::test]
async fn a_player_moving_after_the_push_retries_only_pickup()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Walker")?;
    player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    assert!(
        world.add_entity_silent(Arc::new(MoveOnPush(crate::entity::Entity::new(
            world.clone(),
            Vector3::new(8.1, 64., 8.),
            &pumpkin_data::entity::EntityType::COW,
        ))))
    );
    world.level.maintain_regions_for(chunks).await?;
    let route = world.regions().region_at(chunks[0]).unwrap();
    let destination = world.regions().region_at(chunks[1]).unwrap();
    let owner = world.regions().owner(route)?;
    let mut turn = LocalPlayerTick {
        players: vec![player.clone()],
        ..LocalPlayerTick::default()
    };
    let before = player.tick_counter.load(Ordering::Relaxed);
    turn.push = true;
    let done = owner
        .try_run(|context| {
            turn.ticked = world.try_tick_player(&server, &player, route, None);
            assert!(turn.ticked);
            world.try_player_interactions(context, &player, &mut turn.push, &|_, _| {
                panic!("pickup ran before the new region was acquired")
            })
        })?
        .ok_or("Player's region was busy")??;
    assert!(!done);
    assert!(!turn.push);
    assert_eq!(player.get_entity().chunk_pos.load(), chunks[1]);
    world.maintain_regions().await?;
    let held = world
        .regions()
        .owner(destination)?
        .begin(destination)
        .await?;
    let mut finish = std::pin::pin!(turn.finish(&world, &server));
    assert!(futures::poll!(&mut finish).is_pending());
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), finish).await??;
    assert_eq!(player.tick_counter.load(Ordering::Relaxed), before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_new_leash_retries_only_the_entities_that_have_not_ticked()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{DelayedLeash, Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let cows = [4., 12.].map(|x| {
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64., 8.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        cow
    });
    let (work, route, mut turn) = local_entity_turn(&world, &server, chunks, &[]).await?;
    let held = world.regions().owner(route)?.begin(route).await?;
    assert!(!turn.try_run(&world, &work, route)?);
    assert!(turn.pending.is_none());
    drop(held);

    let knot = BlockPos::new(chunks[1].x * 16 + 4, 64, 8);
    *cows[1].get_entity().delayed_leash.lock().unwrap() = Some(DelayedLeash::Knot(knot));
    assert!(!turn.try_run(&world, &work, route)?);
    let pending = turn.into_pending_batch(&work);
    assert_eq!(pending.entities, [1]);
    assert_eq!(pending.tracking.len(), 1);
    pending.finish(world.clone(), work, &[route]).await?;
    for cow in cows {
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn block_entities_are_collected_after_the_entity_turn()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    for (regional, independent) in [(false, false), (true, false), (true, true)] {
        for replace in [false, true] {
            let folder = tempfile::tempdir()?;
            let server = test_support::server_with(&folder, |config| {
                config.world.region_tick_scheduler = regional;
            })
            .await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            world.level_info.rcu(|info| {
                let mut info = (**info).clone();
                info.game_rules.spawn_mobs = false;
                info.game_rules.advance_weather = false;
                info
            });
            let key = Vector2::new(8, 8);
            world
                .level
                .loaded_chunks
                .insert(key, ChunkData::empty_sync(key.x, key.y));
            let pos = BlockPos::new(128, 64, 128);
            let old = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
            let new = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
            if replace {
                world.add_block_entity(old.clone());
            }
            let chunks = (8..16).flat_map(|x| (8..16).map(move |z| Vector2::new(x, z)));
            world.forced_chunks.lock().unwrap().extend(chunks.clone());
            world.level.maintain_regions_for(chunks).await?;
            let data = world.level.get_entity_chunk(key).await;
            world.activate_entity_chunk(&data);
            let stand = Arc::new(ReplaceAtTick {
                entity: crate::entity::Entity::new(
                    world.clone(),
                    Vector3::new(134., 64., 134.),
                    &EntityType::ARMOR_STAND,
                ),
                replacement: new.clone(),
            });
            assert!(world.add_entity_silent(stand.clone()));
            let now = Instant::now();
            let time = independent.then_some(RegionTickTime {
                scheduled: now,
                now,
                interval: Duration::from_millis(500),
            });
            world.tick_at(&server, time).await?;
            world.finish_regional_ticks().await?;
            assert_eq!(stand.entity.tick_count.load(Ordering::Relaxed), 1);
            assert_eq!(old.calls.load(Ordering::Relaxed), 0);
            assert_eq!(new.calls.load(Ordering::Relaxed), 1);
            server.shutdown().await;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn block_entities_in_a_chunk_loaded_after_planning_tick_once()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, _] = load_distant_chunks(&world);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(4., 64., 8.),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(cow));
    for x in 1..=3 {
        let arriving = Vector2::new(x, 0);
        let (work, route, mut turn) =
            local_entity_turn(&world, &server, [near, arriving], &[]).await?;
        let snapshot = work.regions.block_entity_chunks(&world, &work.entities);
        assert_eq!(snapshot.by_route[&route], [near]);

        set_test_ticket(&world, arriving, true);
        world.level.get_or_fetch_chunk(arriving, |_| ()).await;
        let pos = BlockPos::new(x * 16, 64, 0);
        let counter = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
        world.add_block_entity(counter.clone());
        match x {
            1 => assert!(turn.try_run(&world, &work, route)?),
            2 => {
                turn.into_pending_batch(&work)
                    .finish(world.clone(), work, &[route])
                    .await?;
            }
            _ => {
                // The worker queued this chunk list before the new chunk loaded.
                world
                    .run_block_entity_batches(
                        work.entities.active_chunks.clone(),
                        snapshot.loaded.clone(),
                        snapshot.by_route[&route].clone(),
                    )
                    .await?;
            }
        }
        assert_eq!(counter.calls.load(Ordering::Acquire), 1);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_ring_piston_gets_a_turn_without_an_active_block_entity()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::piston::PistonBlockEntity;
    use pumpkin_data::{Block, BlockDirection};

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    let pos = BlockPos::new(24, 64, 8);
    let chunk = pos.chunk_position();
    world
        .level
        .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    world.level.maintain_regions_for([near, far, chunk]).await?;
    test_support::load_entities(&world, chunk);
    world.level.get_tick_data(
        &mut TickData::default(),
        &std::iter::once(near).collect(),
        0,
    );

    let moving = Arc::new(PistonBlockEntity::new(
        pos,
        Block::STONE.default_state,
        BlockDirection::Up,
        true,
        false,
    ));
    world.add_block_entity(moving.clone());
    let (work, route, mut turn) = local_entity_turn(&world, &server, [near, far], &[]).await?;
    assert!(turn.try_run(&world, &work, route)?);
    assert_eq!(moving.current_progress.load(), 0.5);

    let (work, route, turn) = local_entity_turn(&world, &server, [near, far], &[]).await?;
    turn.into_pending_batch(&work)
        .finish(world.clone(), work, &[route])
        .await?;
    assert_eq!(moving.current_progress.load(), 1.0);
    server.shutdown().await;
    Ok(())
}

fn spawn_cow(world: &Arc<World>, x: f64, z: f64) -> Arc<crate::entity::passive::cow::CowEntity> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(x, 64., z),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(cow.clone()));
    cow
}

#[tokio::test]
async fn a_busy_portal_exit_only_delays_its_crossing_until_the_next_world_tick()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::portal::{PortalDestination, TeleportTransition};
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    let middle = Vector2::new(128, 0);
    world
        .level
        .loaded_chunks
        .insert(middle, ChunkData::empty_sync(middle.x, middle.y));
    let waiting = spawn_cow(&world, 8., 8.);
    let ready = spawn_cow(&world, 2056., 8.);
    world
        .level
        .maintain_regions_for([near, middle, far])
        .await?;
    let exit = Vector3::new(4104., 64., 8.);
    let local = Vector3::new(2059., 64., 8.);
    for (cow, target) in [(&waiting, exit), (&ready, local)] {
        world
            .queue_portal_teleport(
                cow.get_entity().entity_id,
                cow.get_entity().invalidate_pending_teleports(),
                TeleportCause::NetherPortal,
                PortalDestination::Ready(TeleportTransition::absolute(
                    world.clone(),
                    target,
                    None,
                    None,
                )),
            )
            .await;
    }
    let route = world.regions().region_at(far).ok_or("Missing exit")?;
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let turn = DeferredRegions::default();
    tokio::time::timeout(
        Duration::from_secs(5),
        world.drain_pending_transfers(
            Some((&turn, Instant::now())),
            FxHashSet::default(),
            &mut crate::world::shared_gameplay::SharedTurn::default(),
        ),
    )
    .await??;
    assert_eq!(ready.get_entity().pos.load(), local);
    assert_eq!(waiting.get_entity().pos.load().x, 8.);
    assert_eq!(world.pending_portal_teleports.len(), 1);
    assert!(world.level.is_chunk_retained(&far));
    drop(held);

    let mut skipped = DeferredRegions::default();
    let late = world
        .regions()
        .defer_regions(&mut skipped, &std::iter::once(route).collect());
    world
        .finish_late_tick(
            &server,
            world.ticking_chunks(&late),
            NextPhase::Entities,
            None,
            &PendingLightning::new(),
        )
        .await?;
    assert_eq!(world.pending_portal_teleports.len(), 1);
    world
        .drain_pending_transfers(
            Some((&skipped, Instant::now())),
            FxHashSet::default(),
            &mut crate::world::shared_gameplay::SharedTurn::default(),
        )
        .await?;
    assert_eq!(waiting.get_entity().pos.load().x, 8.);
    let now = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    world
        .regional_ticks
        .lock()
        .await
        .begin_tick(
            &world,
            Some(RegionTickTime {
                scheduled: now,
                now,
                interval: Duration::from_millis(50),
            }),
        )
        .await?;
    assert_eq!(waiting.get_entity().pos.load(), exit);
    assert!(world.pending_portal_teleports.is_empty());
    assert!(world.has_portal_ticket(far));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_crossing_keeps_its_ticket_and_only_waits_for_its_own_regions()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::{
        portal::{PortalDestination, TeleportTransition},
        shared_gameplay::SharedTurn,
    };
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    let middle = Vector2::new(128, 0);
    world
        .level
        .loaded_chunks
        .insert(middle, ChunkData::empty_sync(middle.x, middle.y));
    let cow = spawn_cow(&world, 8., 8.);
    let entity = cow.get_entity();
    world
        .level
        .maintain_regions_for([near, middle, far])
        .await?;
    let [source, other, destination] = [near, middle, far].map(|chunk| {
        let route = world.regions().region_at(chunk).unwrap();
        world.regions().owner(route).unwrap()
    });
    let exit = Vector3::new(4104., 64., 8.);
    world
        .queue_portal_teleport(
            entity.entity_id,
            entity.invalidate_pending_teleports(),
            TeleportCause::NetherPortal,
            PortalDestination::Ready(TeleportTransition::absolute(
                world.clone(),
                exit,
                None,
                None,
            )),
        )
        .await;
    let ignored = other.begin(other.route()).await?;
    let selected = DeferredRegions::default();
    let turn = || Some((&selected, Instant::now() + Duration::from_secs(2)));
    let mut transfers = SharedTurn::default();
    let one = source.begin(source.route()).await?;
    world
        .drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers)
        .await?;
    let two = destination.begin(destination.route()).await?;
    drop(one);
    let mut waiting =
        Box::pin(world.drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(waiting);
    assert_eq!(world.pending_portal_teleports.len(), 1);
    assert!(world.level.is_chunk_retained(&far));
    assert_eq!(entity.pos.load().x, 8.);

    world
        .drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers)
        .await?;
    let three = source.begin(source.route()).await?;
    drop(two);
    let mut waiting =
        Box::pin(world.drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(three);
    tokio::time::timeout(Duration::from_secs(2), waiting).await??;
    assert_eq!(entity.pos.load(), exit);
    assert!(world.has_portal_ticket(far));
    assert!(world.pending_portal_teleports.is_empty());
    drop(ignored);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_queued_mount_waits_once_per_blocker_and_survives_cancellation()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{entity::r#type::from_type, world::shared_gameplay::SharedTurn};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let boat = from_type(
        &EntityType::OAK_BOAT,
        Vector3::new(8., 64., 8.),
        &world,
        uuid::Uuid::new_v4(),
    );
    let id = boat.get_entity().entity_id;
    assert!(world.add_entity_silent(boat));
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
    player.get_entity().set_pos(Vector3::new(4104., 64., 8.));
    world.level.maintain_regions_for(chunks).await?;
    let [vehicle, rider] = chunks.map(|chunk| {
        let route = world.regions().region_at(chunk).unwrap();
        world.regions().owner(route).unwrap()
    });
    let selected = DeferredRegions::default();
    let turn = || Some((&selected, Instant::now() + Duration::from_secs(2)));
    let mut transfers = SharedTurn::default();
    let one = vehicle.begin(vehicle.route()).await?;
    world.queue_pending_mount(id, &player);
    world
        .drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers)
        .await?;
    let two = rider.begin(rider.route()).await?;
    drop(one);
    world
        .drain_pending_transfers(
            Some((&selected, Instant::now() + Duration::from_millis(25))),
            FxHashSet::default(),
            &mut transfers,
        )
        .await?;
    assert_eq!(world.pending_mounts.len(), 1);
    let retry = world.drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers);
    futures::FutureExt::now_or_never(retry).ok_or("Waited twice for a stalled rider")??;
    assert!(vehicle.try_run(|_| ())?.is_some());

    let three = vehicle.begin(vehicle.route()).await?;
    drop(two);
    let mut waiting =
        Box::pin(world.drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(waiting);
    assert_eq!(world.pending_mounts.len(), 1);
    assert!(!player.get_entity().has_vehicle());
    world
        .drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers)
        .await?;
    let four = rider.begin(rider.route()).await?;
    drop(three);
    let mut waiting =
        Box::pin(world.drain_pending_transfers(turn(), FxHashSet::default(), &mut transfers));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(four);
    tokio::time::timeout(Duration::from_secs(2), waiting).await??;
    assert!(player.get_entity().has_vehicle());
    assert!(world.pending_mounts.is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_crossing_keeps_its_transfer_permits_until_the_worker_finishes()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::shared_gameplay::SharedTurn;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let cow = spawn_cow(&world, 8., 8.);
    world.level.maintain_regions_for(chunks).await?;
    let before = world.transfers.available_permits();
    let (started, entered) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let mut transfers = SharedTurn::default();
    let selected = DeferredRegions::default();
    let mut running = Box::pin(world.run_pending_transfer(
        Some((&selected, Instant::now(), &mut transfers)),
        cow,
        world.clone(),
        BlockPos::new(4104, 64, 8),
        Vec::new(),
        move |_, _| {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        },
    ));
    tokio::select! {
        result = &mut running => panic!("crossing finished while its worker was held {result:?}"),
        started = entered => started?,
    }
    drop(running);
    assert_eq!(world.transfers.available_permits(), before - 2);
    let mut collecting = Box::pin(transfers.collect());
    assert!(futures::poll!(&mut collecting).is_pending());
    release.send(())?;
    assert!(tokio::time::timeout(Duration::from_secs(2), collecting).await??);
    assert_eq!(world.transfers.available_permits(), before);
    assert!(!transfers.collect().await?);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_gateway_survives_cancelled_admission_and_alternating_busy_owners()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::{
        portal::{PortalDestination, PortalProcessor, PortalType},
        shared_gameplay::SharedTurn,
    };
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let cow = spawn_cow(&world, 8., 8.);
    world.level.maintain_regions_for(chunks).await?;
    let [left, right] = chunks.map(|chunk| {
        let route = world.regions().region_at(chunk).unwrap();
        world.regions().owner(route).unwrap()
    });
    let entity = cow.get_entity();
    let request = Arc::new(());
    let mut portal = PortalProcessor::new(
        PortalType::EndGateway,
        entity.block_pos.load(),
        world.clone(),
    );
    portal.gateway_request = Some(request.clone());
    *entity.portal_manager.lock().unwrap() = Some(portal);
    world
        .queue_portal_teleport(
            entity.entity_id,
            entity.invalidate_pending_teleports(),
            TeleportCause::EndGateway,
            PortalDestination::Gateway(request, None),
        )
        .await;
    let selected = DeferredRegions::default();
    let turn = || Some((&selected, Instant::now() + Duration::from_secs(2)));
    let mut gateway = SharedTurn::default();
    let one = left.begin(left.route()).await?;
    world
        .drain_pending_transfers(turn(), FxHashSet::default(), &mut gateway)
        .await?;
    let two = right.begin(right.route()).await?;
    drop(one);
    let mut waiting =
        Box::pin(world.drain_pending_transfers(turn(), FxHashSet::default(), &mut gateway));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(waiting);
    assert_eq!(world.pending_portal_teleports.len(), 1);
    assert!(entity.portal_manager.lock().unwrap().is_some());
    world
        .drain_pending_transfers(turn(), FxHashSet::default(), &mut gateway)
        .await?;
    let three = left.begin(left.route()).await?;
    drop(two);
    let mut waiting =
        Box::pin(world.drain_pending_transfers(turn(), FxHashSet::default(), &mut gateway));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(three);
    tokio::time::timeout(Duration::from_secs(2), waiting).await??;
    assert!(world.pending_portal_teleports.is_empty());
    assert!(entity.portal_manager.lock().unwrap().is_none());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_mount_waits_for_the_rider_and_the_vehicle_gateway()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::r#type::from_type;
    use crate::world::portal::{PortalDestination, PortalProcessor, PortalType};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let boat = from_type(
        &EntityType::OAK_BOAT,
        Vector3::new(8., 64., 8.),
        &world,
        uuid::Uuid::new_v4(),
    );
    let id = boat.get_entity().entity_id;
    assert!(world.add_entity_silent(boat.clone()));
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
    player.get_entity().set_pos(Vector3::new(4104., 64., 8.));
    world.level.maintain_regions_for(chunks).await?;
    let rider = world
        .regions()
        .region_at(chunks[1])
        .ok_or("Missing rider")?;
    let vehicle = world
        .regions()
        .region_at(chunks[0])
        .ok_or("Missing vehicle")?;
    let held = world.regions().owner(rider)?.begin(rider).await?;
    world.queue_pending_mount(id, &player);
    let turn = DeferredRegions::default();
    tokio::time::timeout(
        Duration::from_secs(5),
        world.drain_pending_transfers(
            Some((&turn, Instant::now())),
            FxHashSet::default(),
            &mut crate::world::shared_gameplay::SharedTurn::default(),
        ),
    )
    .await??;
    assert!(!player.get_entity().has_vehicle());
    assert_eq!(world.pending_mounts.len(), 1);
    assert!(world.regions().owner(vehicle)?.try_run(|_| ())?.is_some());
    drop(held);

    // Once the player reaches the boat, only the gateway needs the far region.
    let entity = boat.get_entity();
    player.get_entity().set_pos(entity.pos.load());
    world.level.maintain_regions_for(chunks).await?;
    let held = world.regions().owner(rider)?.begin(rider).await?;
    let request = Arc::new(());
    let mut portal = PortalProcessor::new(
        PortalType::EndGateway,
        entity.block_pos.load(),
        world.clone(),
    );
    portal.gateway_request = Some(request.clone());
    *entity.portal_manager.lock().unwrap() = Some(portal);
    world
        .queue_portal_teleport(
            id,
            entity.invalidate_pending_teleports(),
            TeleportCause::EndGateway,
            PortalDestination::Gateway(request, None),
        )
        .await;
    entity.invalidate_pending_teleports();
    tokio::time::timeout(
        Duration::from_secs(5),
        world.drain_pending_transfers(
            Some((&turn, Instant::now())),
            FxHashSet::default(),
            &mut crate::world::shared_gameplay::SharedTurn::default(),
        ),
    )
    .await??;
    assert!(entity.portal_manager.lock().unwrap().is_some());
    assert_eq!(world.pending_mounts.len(), 1);
    assert!(!player.get_entity().has_vehicle());
    drop(held);
    world
        .drain_pending_transfers(
            Some((&turn, Instant::now())),
            FxHashSet::default(),
            &mut crate::world::shared_gameplay::SharedTurn::default(),
        )
        .await?;
    assert!(entity.portal_manager.lock().unwrap().is_none());
    assert!(world.pending_portal_teleports.is_empty());
    assert!(player.get_entity().has_vehicle());
    assert!(world.pending_mounts.is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn late_turns_share_the_area_and_filter_new_loads_by_cell()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    world.level.maintain_regions_for([near, far]).await?;
    let arriving = Vector2::new(1, 0);
    let area = Arc::new((0..128).map(|x| Vector2::new(x, 0)).chain([far]).collect());
    *world.active_chunks.write().unwrap() = Arc::clone(&area);
    let slow = world
        .regions()
        .region_at(near)
        .ok_or("Missing near region")?;
    let mut skipped = DeferredRegions::default();
    let only_slow = world
        .regions()
        .defer_regions(&mut skipped, &std::iter::once(slow).collect());
    let ready = world.ticking_chunks(&skipped);
    let late = world.ticking_chunks(&only_slow);
    assert!(Arc::ptr_eq(&ready.area, &late.area));
    assert_eq!(&*ready.loaded(&world.level), &[far]);
    assert_eq!(&*late.loaded(&world.level), &[near]);
    assert!(late.contains(arriving));
    assert!(!ready.contains(arriving));

    set_test_ticket(&world, arriving, true);
    world.level.get_or_fetch_chunk(arriving, |_| ()).await;
    let expected: Vec<_> = area
        .iter()
        .copied()
        .filter(|&pos| pos == near || pos == arriving)
        .collect();
    assert_eq!(&*late.loaded(&world.level), expected.as_slice());
    assert_eq!(&*ready.loaded(&world.level), &[far]);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_unpublished_chunk_leaves_the_whole_batch_for_routing()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::{Block, fluid::Fluid};
    use pumpkin_world::tick::OrderedTick;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    world.level.maintain_regions_for([near]).await?;
    let route = world.regions().single_region().unwrap();
    let path = BlockPos::new(4, 64, 4);
    let water = BlockPos::new(far.x * 16, 64, 0);
    world
        .level
        .loaded_chunks
        .get(&near)
        .unwrap()
        .set_block_absolute_y(4, 64, 4, Block::DIRT_PATH.default_state.id);
    let mut data = TickData::default();
    data.block_ticks
        .push(OrderedTick::new(path, &Block::DIRT_PATH));
    data.fluid_ticks
        .push(OrderedTick::new(water, &Fluid::WATER));
    assert!(!world.try_tick_chunk_callbacks(route, &data, |_| panic!("unrouted batch started"))?);
    assert_eq!(world.get_block(&path).id, Block::DIRT_PATH.id);
    world
        .apply_chunk_ticks(data, &crate::world::TickingChunks::default())
        .await?;
    assert_eq!(world.get_block(&path).id, Block::DIRT.id);
    assert_ne!(world.regions().region_at(far).unwrap(), route);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn the_only_region_can_finish_a_late_turn_without_skipping_the_next_tick()
-> Result<(), Box<dyn std::error::Error>> {
    use futures::FutureExt;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    world.level.maintain_regions_for([chunk]).await?;
    let route = world.regions().single_region().ok_or("missing region")?;
    let mut ticks = world.regional_ticks.lock().await;
    let deadline = || Instant::now() + Duration::from_secs(5);
    for stalled in [false, true] {
        let (send, receive) = tokio::sync::oneshot::channel();
        ticks
            .submit(
                Some(world.regions().tick_route_snapshot()),
                std::iter::once(vec![route]),
                Instant::now(),
                |turns| async move {
                    receive.await.unwrap();
                    turns[0].complete();
                    Ok(())
                },
            )
            .await?;
        assert!(ticks.pending_turns(&world).routes.contains(&route));
        if stalled {
            ticks.finish_previous_turn(&world, Instant::now()).await?;
            assert!(ticks.pending_turns(&world).routes.contains(&route));
            ticks
                .finish_previous_turn(&world, deadline())
                .now_or_never()
                .expect("a stalled turn only gets one extra wait")?;
            send.send(()).unwrap();
            ticks.reap(None).await?;
        } else {
            let mut wait = std::pin::pin!(ticks.finish_previous_turn(&world, deadline()));
            assert!(futures::poll!(&mut wait).is_pending());
            send.send(()).unwrap();
            wait.await?;
        }
        assert!(ticks.frames.is_empty());
        assert!(!ticks.pending_turns(&world).routes.contains(&route));
    }
    drop(ticks);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_busy_single_region_resumes_without_advancing_its_queues_twice()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::Block;
    use pumpkin_world::tick::TickPriority;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.spawn_mobs = false;
        info.game_rules.random_tick_speed = 0;
        info
    });
    let chunk = Vector2::new(0, 0);
    let data = ChunkData::empty_sync(0, 0);
    let due = BlockPos::new(4, 64, 4);
    let later = BlockPos::new(8, 64, 4);
    for x in [4, 8] {
        data.set_block_absolute_y(x, 64, 4, Block::DIRT_PATH.default_state.id);
    }
    world.level.loaded_chunks.insert(chunk, data.clone());
    world.level.maintain_regions_for([chunk]).await?;
    *world.active_chunks.write().unwrap() = Arc::new(std::iter::once(chunk).collect());
    let entities = world.level.get_entity_chunk(chunk).await;
    world.activate_entity_chunk(&entities);
    world.schedule_block_tick(&Block::DIRT_PATH, due, 0, TickPriority::Normal);
    world.schedule_block_tick(&Block::DIRT_PATH, later, 2, TickPriority::Normal);

    let route = world.regions().single_region().unwrap();
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let now = Instant::now();
    let time = RegionTickTime {
        now,
        scheduled: now,
        interval: Duration::from_millis(1),
    };
    let snapshot = world.level.begin_regional_chunk_tick();
    let mut deferred = DeferredRegions::default();
    let mut ticks = world.regional_ticks.lock().await;
    tokio::time::timeout(
        Duration::from_secs(3),
        world.tick_chunk_groups(&mut ticks, &mut deferred, time, snapshot),
    )
    .await??;
    assert!(deferred.contains(route));
    assert_eq!(world.get_block(&due).id, Block::DIRT_PATH.id);
    assert_eq!(data.inhabited_time.load(Ordering::Relaxed), 0);
    drop(held);
    tokio::time::timeout(Duration::from_secs(3), ticks.reap(None)).await??;
    assert_eq!(world.get_block(&due).id, Block::DIRT.id);
    assert!(world.is_block_tick_scheduled(&later, &Block::DIRT_PATH));
    assert_eq!(data.inhabited_time.load(Ordering::Relaxed), 1);

    let snapshot = world.level.begin_regional_chunk_tick();
    let deadline = Instant::now() + Duration::from_secs(3);
    let work = world
        .collect_single_region(&mut ticks, route, deadline, snapshot)
        .await?;
    assert!(matches!(work, ChunkWork::Running(0)));
    assert_eq!(world.get_block(&later).id, Block::DIRT.id);
    drop(ticks);
    server.shutdown().await;
    Ok(())
}

async fn load_chunks_with_tick_counters(
    world: &Arc<World>,
    chunks: [Vector2<i32>; 2],
) -> Result<[Arc<Counter>; 2], SchedulerError> {
    let counters = chunks.map(|chunk| {
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        let pos = BlockPos::new(chunk.x * 16, 64, chunk.y * 16);
        let counter = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
        world.add_block_entity(counter.clone());
        counter
    });
    world.forced_chunks.lock().unwrap().extend(chunks);
    world.level.maintain_regions_for(chunks).await?;
    for chunk in chunks {
        let data = world.level.get_entity_chunk(chunk).await;
        world.activate_entity_chunk(&data);
    }
    Ok(counters)
}

async fn hold_chunk_batch(
    world: &Arc<World>,
    slow: RegionRoute,
    fast: RegionRoute,
) -> Result<tokio::sync::oneshot::Sender<()>, RegionAccessError> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let mut deferred = DeferredRegions::default();
    let mut ticks = world.regional_ticks.lock().await;
    ticks
        .submit(
            Some(world.regions().tick_route_snapshot()),
            std::iter::once(vec![slow]),
            Instant::now(),
            |turns| async move {
                receive.await.unwrap();
                turns[0].complete();
                Ok(())
            },
        )
        .await?;
    let _ = ticks.resume_late(
        0,
        world,
        &mut deferred,
        NextPhase::Weather {
            random_tick_speed: 0,
            spawn_passives: false,
        },
    );
    assert!(deferred.contains(slow));
    assert!(!deferred.contains(fast));
    Ok(send)
}

#[tokio::test]
async fn a_due_function_waits_for_a_late_chunk_before_leaving_the_schedule()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = [Vector2::new(8, 8), Vector2::new(264, 8)];
    let _counters = load_chunks_with_tick_counters(&world, chunks).await?;
    let [slow, fast] = chunks.map(|pos| world.regions().region_at(pos).unwrap());
    let release = hold_chunk_batch(&world, slow, fast).await?;
    server
        .scheduled_functions
        .schedule("probe".into(), 0, "test:probe".into(), false, false);
    let now = Instant::now();
    let mut pulse = Box::pin(server.tick_at(Some(RegionTickTime {
        now,
        scheduled: now,
        interval: Duration::from_millis(10),
    })));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut pulse)
            .await
            .is_err()
    );
    let waiting = server.scheduled_functions.get_event_ids();
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), pulse).await??;
    assert_eq!(waiting, ["probe"]);
    assert!(server.scheduled_functions.get_event_ids().is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn plugin_load_and_tick_boundaries_wait_for_outstanding_regions()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = [Vector2::new(8, 8), Vector2::new(264, 8)];
    let counters = load_chunks_with_tick_counters(&world, chunks).await?;
    let [slow, fast] = chunks.map(|pos| world.regions().region_at(pos).unwrap());
    let release = hold_chunk_batch(&world, slow, fast).await?;
    let mut load = std::pin::pin!(server.plugin_manager.load_test_plugin(&server));
    let wait = Duration::from_millis(100);
    assert!(tokio::time::timeout(wait, &mut load).await.is_err());
    assert!(server.plugin_manager.has_loaded_plugins());
    release.send(()).unwrap();
    load.await?;

    let release = hold_chunk_batch(&world, slow, fast).await?;
    let now = Instant::now();
    let time = RegionTickTime {
        scheduled: now,
        now,
        interval: Duration::from_millis(5),
    };
    let mut tick = std::pin::pin!(world.tick_at(&server, Some(time)));
    assert!(tokio::time::timeout(wait, &mut tick).await.is_err());
    release.send(()).unwrap();
    tick.await?;
    let before = counters[1].calls.load(Ordering::Acquire);
    world.tick_at(&server, Some(time)).await?;
    assert_eq!(counters[1].calls.load(Ordering::Acquire), before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_plugin_load_from_a_callback_only_drains_an_idle_world()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        events::{EventPriority, server::ServerTickStartEvent},
    };

    struct Load(tokio::sync::mpsc::UnboundedSender<bool>);
    impl EventRwHandler<ServerTickStartEvent> for Load {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            _: &'a mut ServerTickStartEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let result = server.plugin_manager.load_test_plugin(server).await;
                let _ = self.0.send(result.is_ok());
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (report, mut result) = tokio::sync::mpsc::unbounded_channel();
    let manager = &server.plugin_manager;
    manager.register_blocking(Arc::new(Load(report)), EventPriority::Normal, None);
    let turn = world.turn.lock().await;
    tokio::time::timeout(
        Duration::from_secs(2),
        manager.fire(&server, ServerTickStartEvent::new(0)),
    )
    .await?;
    assert_eq!(result.try_recv(), Ok(false));
    drop(turn);
    manager.fire(&server, ServerTickStartEvent::new(1)).await;
    assert_eq!(result.try_recv(), Ok(true));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_chunk_batch_finishes_the_rest_of_its_tick_once()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.spawn_mobs = false;
        info.game_rules.advance_weather = false;
        info
    });
    let chunks = [Vector2::new(8, 8), Vector2::new(264, 8)];
    let counters = load_chunks_with_tick_counters(&world, chunks).await?;
    world.tick(&server).await?;
    let slow = world.regions().region_at(chunks[0]).unwrap();
    let fast = world.regions().region_at(chunks[1]).unwrap();
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.spawn_mobs = true;
        info.game_rules.spawn_patrols = true;
        info.game_rules.spawn_monsters = true;
        info.difficulty = pumpkin_util::Difficulty::Normal;
        info
    });
    assert!(world.patrol_spawner.is_due());
    let start = Instant::now();
    for round in 1..=3 {
        let send = hold_chunk_batch(&world, slow, fast).await?;
        let held = world.regions().owner(slow)?.begin(slow).await?;
        let now = start + Duration::from_millis(50 * round as u64);
        world
            .tick_at(
                &server,
                Some(RegionTickTime {
                    scheduled: now,
                    now,
                    interval: Duration::from_millis(50),
                }),
            )
            .await?;
        tokio::time::timeout(Duration::from_secs(3), counters[1].wait_for(round + 1)).await?;
        assert_eq!(counters[0].calls.load(Ordering::Acquire), round);
        if round == 1 {
            assert!(world.patrol_spawner.is_due());
        }
        drop(held);
        send.send(()).unwrap();
        world.finish_regional_ticks().await?;
        assert!(!world.patrol_spawner.is_due());
        for counter in &counters {
            assert_eq!(counter.calls.load(Ordering::Acquire), round + 1);
        }
    }
    // Missing the same deadline must not keep one region waiting on the other.
    let (first, wait_first) = tokio::sync::oneshot::channel();
    let (second, wait_second) = tokio::sync::oneshot::channel();
    let mut ticks = world.regional_ticks.lock().await;
    ticks
        .submit(
            Some(world.regions().tick_route_snapshot()),
            [vec![slow], vec![fast]].into_iter(),
            Instant::now(),
            |turns| async move {
                wait_first.await.unwrap();
                turns[0].complete();
                wait_second.await.unwrap();
                turns[1].complete();
                Ok(())
            },
        )
        .await?;
    let _ = ticks.resume_late(
        0,
        &world,
        &mut DeferredRegions::default(),
        NextPhase::Weather {
            random_tick_speed: 0,
            spawn_passives: false,
        },
    );
    drop(ticks);
    first.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), counters[0].wait_for(5)).await?;
    assert_eq!(counters[1].calls.load(Ordering::Acquire), 4);
    second.send(()).unwrap();
    world.finish_regional_ticks().await?;
    assert_eq!(counters[1].calls.load(Ordering::Acquire), 5);
    server.shutdown().await;
    Ok(())
}

async fn run_split_entity_tick(
    server: &Arc<Server>,
    world: &Arc<World>,
    before: impl FnOnce(&[Arc<dyn EntityBase>; 2]),
    between: impl FnOnce(&[Arc<dyn EntityBase>; 2]),
) -> Result<[Arc<dyn EntityBase>; 2], Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.spawn_mobs = false;
        info.game_rules.advance_weather = false;
        info
    });
    let chunks = [Vector2::new(8, 8), Vector2::new(72, 8)];
    let counters = load_chunks_with_tick_counters(world, chunks).await?;
    world.tick(server).await?;
    let cows = chunks.map(|chunk| -> Arc<dyn EntityBase> {
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(
                f64::from(chunk.x * 16 + 4),
                64.,
                f64::from(chunk.y * 16 + 4),
            ),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        cow
    });
    world.maintain_regions().await?;
    let [a, b] = chunks.map(|chunk| world.regions().region_at(chunk).unwrap());
    assert_ne!(a, b);
    let (first, wait_first) = tokio::sync::oneshot::channel();
    let (second, wait_second) = tokio::sync::oneshot::channel();
    let mut ticks = world.regional_ticks.lock().await;
    ticks
        .submit(
            Some(world.regions().tick_route_snapshot()),
            [vec![a], vec![b]].into_iter(),
            Instant::now(),
            |turns| async move {
                wait_first.await.unwrap();
                turns[0].complete();
                wait_second.await.unwrap();
                turns[1].complete();
                Ok(())
            },
        )
        .await?;
    let _ = ticks.resume_late(
        0,
        world,
        &mut DeferredRegions::default(),
        NextPhase::Weather {
            random_tick_speed: 0,
            spawn_passives: false,
        },
    );
    drop(ticks);
    before(&cows);
    world.maintain_regions().await?;
    first.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), counters[0].wait_for(2)).await?;
    assert_eq!(cows[0].get_entity().tick_count.load(Ordering::Relaxed), 1);
    assert_eq!(cows[1].get_entity().tick_count.load(Ordering::Relaxed), 0);
    between(&cows);
    second.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), world.finish_regional_ticks()).await??;
    assert_eq!(counters[1].calls.load(Ordering::Acquire), 2);
    assert_eq!(cows[1].get_entity().tick_count.load(Ordering::Relaxed), 1);
    Ok(cows)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_entity_turn_does_not_retick_a_teleported_cow()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let cows = run_split_entity_tick(
        &server,
        &world,
        |_| {},
        |[first, second]| {
            let mut destination = second.get_entity().pos.load();
            destination.x += 4.;
            first.teleport(destination, None, None, world.clone());
            assert_eq!(
                first.get_entity().chunk_pos.load(),
                second.get_entity().chunk_pos.load()
            );
        },
    )
    .await?;
    let count = cows[0].get_entity().tick_count.load(Ordering::Relaxed);
    server.shutdown().await;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn entities_activated_between_deferral_and_planning_tick_once()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let newcomer = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(138., 64., 132.),
        &EntityType::COW,
    ));
    run_split_entity_tick(
        &server,
        &world,
        |_| assert!(world.add_entity_silent(newcomer.clone())),
        |[_, second]| {
            newcomer.teleport(second.get_entity().pos.load(), None, None, world.clone());
        },
    )
    .await?;
    assert_eq!(newcomer.get_entity().tick_count.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_turn_keeps_a_new_arrival_after_it_moves_to_a_finished_region()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let newcomer = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(1158., 64., 132.),
        &EntityType::COW,
    ));
    run_split_entity_tick(
        &server,
        &world,
        |_| assert!(world.add_entity_silent(newcomer.clone())),
        |[first, _]| {
            let id = newcomer.get_entity().entity_id;
            let mut ticks = world.regional_ticks.try_lock().unwrap();
            assert!(ticks.pending_turns(&world).entities.contains(&id));
            drop(ticks);
            newcomer.teleport(first.get_entity().pos.load(), None, None, world.clone());
            let mut ticks = world.regional_ticks.try_lock().unwrap();
            assert!(ticks.pending_turns(&world).entities.contains(&id));
            let assignments = ticks.frames[0]
                .pending_entities
                .iter()
                .filter(|&&(_, entity_id)| entity_id == id)
                .count();
            assert_eq!(assignments, 1);
        },
    )
    .await?;
    assert_eq!(newcomer.get_entity().tick_count.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rider_mounted_across_split_turns_ticks_once() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    run_split_entity_tick(
        &server,
        &world,
        |[first, second]| {
            second.teleport(first.get_entity().pos.load(), None, None, world.clone());
            assert!(
                first
                    .get_entity()
                    .add_passenger_forced(first.clone(), second.clone())
            );
        },
        |_| {},
    )
    .await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_entity_keeps_its_turn_after_moving_to_a_finished_region()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let cows = run_split_entity_tick(
        &server,
        &world,
        |_| {},
        |[first, second]| {
            let mut destination = first.get_entity().pos.load();
            destination.x += 4.;
            second.teleport(destination, None, None, world.clone());
            assert_eq!(
                second.get_entity().chunk_pos.load(),
                first.get_entity().chunk_pos.load()
            );
        },
    )
    .await?;
    assert_eq!(cows[0].get_entity().tick_count.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_turn_keeps_the_original_area_for_block_events_and_entities()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    run_split_entity_tick(
        &server,
        &world,
        |cows| {
            for cow in cows {
                let pos = cow.get_entity().block_pos.load();
                world.add_synced_block_event(pos, &pumpkin_data::Block::STONE, 0, 0);
            }
        },
        |_| {
            assert_eq!(world.synced_block_event_queue.lock().unwrap().len(), 1);
            *world.active_chunks.write().unwrap() = Arc::default();
        },
    )
    .await?;
    assert!(world.synced_block_event_queue.lock().unwrap().is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_entity_turn_does_not_repeat_tracking_after_a_merge()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let cows = run_split_entity_tick(
        &server,
        &world,
        |_| {},
        |[first, second]| {
            for cow in [first, second] {
                cow.push_by(Vector3::new(0.1, 0., 0.));
                assert!(cow.get_entity().velocity_dirty.load(Ordering::Relaxed));
            }
            let bridge = Vector2::new(40, 8);
            world
                .level
                .insert_loaded_chunk(bridge, ChunkData::empty_sync(bridge.x, bridge.y));
        },
    )
    .await?;
    let [a, b] = cows.each_ref().map(|cow| {
        world
            .regions()
            .region_at(cow.get_entity().chunk_pos.load())
            .unwrap()
    });
    assert_eq!(a, b);
    assert_eq!(cows[0].get_entity().tick_count.load(Ordering::Relaxed), 1);
    let dirty = cows
        .each_ref()
        .map(|cow| cow.get_entity().velocity_dirty.load(Ordering::Relaxed));
    server.shutdown().await;
    assert_eq!(dirty, [true, false]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn following_a_camera_into_a_late_region_ticks_the_spectator_once()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::{GameMode, math::vector3::Vector3};
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let (spectator, _peer) = test_support::java_sound_recipient(&server, &world, "Watcher")?;
    let (target, _target_peer) = test_support::java_sound_recipient(&server, &world, "Target")?;
    spectator.get_entity().set_pos(Vector3::new(8., 64., 8.));
    target.get_entity().set_pos(Vector3::new(4104., 64., 8.));
    spectator.gamemode.store(GameMode::Spectator);
    spectator.set_client_loaded(true);
    target.set_client_loaded(true);
    spectator.set_camera_entity_id(target.entity_id());
    world.level.maintain_regions_for(chunks).await?;
    let fast = world.regions().region_at(chunks[0]).unwrap();
    let slow = world.regions().region_at(chunks[1]).unwrap();
    let send = hold_chunk_batch(&world, slow, fast).await?;
    let before = spectator.tick_counter.load(Ordering::Relaxed);
    world
        .tick_players(&server, std::slice::from_ref(&spectator), true, None)
        .await?;
    assert_eq!(spectator.get_entity().chunk_pos.load(), chunks[1]);
    send.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), world.finish_regional_ticks()).await??;
    assert_eq!(spectator.tick_counter.load(Ordering::Relaxed), before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_single_owner_keeps_idle_viewers_out_of_the_input_order()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (first, _first_peer) = test_support::java_sound_recipient(&server, &world, "First")?;
    let (idle, _idle_peer) = test_support::java_sound_recipient(&server, &world, "Idle")?;
    let (last, _last_peer) = test_support::java_sound_recipient(&server, &world, "Last")?;
    let players = [first, idle, last];
    for player in &players {
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    }
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    world.level.maintain_regions_for([chunk]).await?;
    let route = world
        .single_player_region(players.iter())
        .ok_or("Expected one player region")?;
    assert!(world.player_groups(&players, true).is_empty());
    for index in [0, 2] {
        players[index]
            .client
            .java()
            .ok_or("Expected Java player")?
            .packet_sequence
            .store(3, Ordering::Relaxed);
    }
    let groups = world.player_groups(&players, true);
    let [(routes, group)] = groups.as_slice() else {
        panic!("Expected a single packet group");
    };
    assert_eq!(routes.as_slice(), &[route]);
    let ids = |batch: &[Arc<Player>]| batch.iter().map(|p| p.entity_id()).collect::<Vec<_>>();
    assert_eq!(
        ids(&group.players),
        [players[0].entity_id(), players[2].entity_id()]
    );
    assert_eq!(ids(&group.idle_viewers), [players[1].entity_id()]);
    let groups = world.player_groups(&players, false);
    assert_eq!(groups.len(), 1);
    assert_eq!(ids(&groups[0].1.players), ids(&players));
    assert!(groups[0].1.idle_viewers.is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn idle_viewers_batch_with_their_region_without_getting_packet_turns()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let (active, _active_peer) = test_support::java_sound_recipient(&server, &world, "Active")?;
    let (near, _near_peer) = test_support::java_sound_recipient(&server, &world, "Near")?;
    let (far, _far_peer) = test_support::java_sound_recipient(&server, &world, "Far")?;
    active.get_entity().set_pos(Vector3::new(8., 64., 8.));
    near.get_entity().set_pos(Vector3::new(9., 64., 8.));
    far.get_entity().set_pos(Vector3::new(4104., 64., 8.));
    world.level.maintain_regions_for(chunks).await?;
    let players = world.players.load_full();
    assert!(world.player_groups(&players, true).is_empty());

    active
        .client
        .java()
        .ok_or("Expected Java player")?
        .packet_sequence
        .store(3, Ordering::Relaxed);
    let groups = world.player_groups(&players, true);
    assert_eq!(groups.len(), 1);
    let group = &groups[0].1;
    assert_eq!(group.players.len(), 1);
    assert!(Arc::ptr_eq(&group.players[0], &active));
    assert_eq!(group.idle_viewers.len(), 1);
    assert!(Arc::ptr_eq(&group.idle_viewers[0], &near));
    assert_eq!(
        world
            .player_groups(&players, false)
            .iter()
            .map(|(_, group)| group.players.len())
            .sum::<usize>(),
        3
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_move_keeps_exactly_one_player_tick() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, MultiVersionJavaPacket, RawPacket, java::server::play::SPlayerPosition,
    };
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Moving")?;
    player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    player.set_client_loaded(true);
    world.level.maintain_regions_for(chunks).await?;
    let target = world
        .regions()
        .region_at(chunks[1])
        .ok_or("Missing destination")?;
    let held = world.regions().owner(target)?.begin(target).await?;
    let before = player.tick_counter.load(Ordering::Relaxed);
    let mut data = Vec::new();
    SPlayerPosition {
        position: Vector3::new(4104., 64., 8.),
        collision: 0,
    }
    .write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
    player.inbound_packets.push(RawPacket {
        id: SPlayerPosition::to_id(CURRENT_MC_VERSION),
        payload: data.into(),
    });
    let mut ticks = world.regional_ticks.lock().await;
    let mut deferred = DeferredRegions::default();
    let now = Instant::now();
    let time = RegionTickTime {
        scheduled: now,
        now,
        interval: Duration::from_millis(5),
    };
    let barrier = world
        .tick_player_groups(&server, &mut ticks, &mut deferred, time, true)
        .await?
        .ok_or("Packet did not miss its deadline")?;
    assert!(world.ticking_players(&deferred).is_empty());
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), async {
        while player.get_entity().chunk_pos.load() != chunks[1] {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    // The player still belongs to the turn waiting at the packet barrier.
    assert!(world.ticking_players(&deferred).is_empty());
    let mut next_tick = DeferredRegions::default();
    ticks.pending_turns(&world).defer_players(&mut next_tick);
    assert!(world.ticking_players(&next_tick).is_empty());
    assert!(
        barrier
            .send((false, world.level.begin_regional_chunk_tick()))
            .is_ok()
    );
    tokio::time::timeout(Duration::from_secs(5), ticks.reap(None)).await??;
    assert_eq!(player.tick_counter.load(Ordering::Relaxed), before + 1);
    drop(ticks);
    server.shutdown().await;
    Ok(())
}

fn test_pulse(base: Instant, index: u64) -> RegionTickTime {
    let scheduled = base + Duration::from_millis(50 * index);
    RegionTickTime {
        scheduled,
        now: Instant::now().max(scheduled),
        interval: Duration::from_millis(50),
    }
}

fn player_rotation(yaw: f32) -> Result<pumpkin_protocol::RawPacket, Box<dyn std::error::Error>> {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, MultiVersionJavaPacket, RawPacket, java::server::play::SPlayerRotation,
    };
    let mut rotation = Vec::new();
    SPlayerRotation {
        yaw,
        pitch: 0.,
        ground: true,
        horizontal_collision: false,
    }
    .write_packet_data(&mut rotation, &CURRENT_MC_VERSION)?;
    Ok(RawPacket {
        id: SPlayerRotation::to_id(CURRENT_MC_VERSION),
        payload: rotation.into(),
    })
}

async fn wait_for_release(world: &World, chunk: Vector2<i32>) {
    let fast = world.regions().region_at(chunk).unwrap();
    while world
        .regional_ticks
        .lock()
        .await
        .pending_turns(world)
        .routes
        .contains(&fast)
    {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_block_entity_does_not_stop_another_regions_next_tick()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.spawn_mobs = false;
        info.game_rules.random_tick_speed = 0;
        info.game_rules.advance_weather = false;
        info
    });
    let chunks = [Vector2::new(8, 8), Vector2::new(264, 8)];
    let counters = load_chunks_with_tick_counters(&world, chunks).await?;
    world.tick(&server).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Local")?;
    player
        .get_entity()
        .set_pos(pumpkin_util::math::vector3::Vector3::new(4232., 64., 132.));
    let mut view = player.watched_section.load();
    view.center = chunks[1];
    player.watched_section.store(view);
    player.set_client_loaded(true);
    world.maintain_regions().await?;
    // Blocking a callback would also stall the other region on a single worker.
    let slow = world.regions().region_at(chunks[0]).unwrap();
    let held = world.regions().owner(slow)?.begin(slow).await?;
    let cow = crate::entity::passive::cow::CowEntity::new(crate::entity::Entity::new(
        world.clone(),
        pumpkin_util::math::vector3::Vector3::new(132., 64., 132.),
        &pumpkin_data::entity::EntityType::COW,
    ));
    let member = cow.get_entity().region_member();
    let base = Instant::now();
    let pulse = |index| test_pulse(base, index);
    let rotation = player_rotation(45.)?;
    let mut stage = "initial region turn";
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut ticks = world.regional_ticks.lock().await;
        world
            .tick_regions(
                &server,
                &mut ticks,
                &mut DeferredRegions::default(),
                pulse(0u64),
                world.level.begin_regional_chunk_tick(),
            )
            .await?;
        assert!(ticks.pending_turns(&world).routes.contains(&slow));
        drop(ticks);
        stage = "independent region's first block tick";
        counters[1].wait_for(2).await;
        stage = "independent region's first release";
        wait_for_release(&world, chunks[1]).await;
        let fast_cow = spawn_cow(&world, 4228., 132.);
        assert!(world.add_entity_silent(cow.clone()));
        assert!(
            world
                .entity_tracker
                .has_entity_with_id(cow.get_entity().entity_id)
        );
        let before = player.tick_counter.load(Ordering::Relaxed);
        stage = "independent region's player tick";
        world.tick_at(&server, Some(pulse(1u64))).await?;
        stage = "independent region's second block tick";
        assert_eq!(world.regions().published_region_for_member(member), None);
        counters[1].wait_for(3).await;
        assert_eq!(player.tick_counter.load(Ordering::Relaxed), before + 1);
        assert_eq!(fast_cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 0);
        stage = "independent region's packet";
        player.inbound_packets.push(rotation);
        world.tick_at(&server, Some(pulse(2u64))).await?;
        counters[1].wait_for(4).await;
        assert_eq!(player.get_entity().yaw.load(), 45.);
        assert_eq!(player.tick_counter.load(Ordering::Relaxed), before + 2);
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 0);
        Ok::<_, RegionAccessError>(())
    })
    .await
    .map_err(|_| format!("Timed out waiting for {stage}"))??;
    assert_eq!(counters[0].calls.load(Ordering::Acquire), 1);
    let mut manual = std::pin::pin!(world.tick(&server));
    assert!(
        tokio::time::timeout(Duration::from_millis(5), &mut manual)
            .await
            .is_err()
    );
    drop(held);
    manual.await?;
    assert_eq!(
        world.regions().published_region_for_member(member),
        Some(slow)
    );
    assert_eq!(counters[0].calls.load(Ordering::Acquire), 3);
    assert_eq!(counters[1].calls.load(Ordering::Acquire), 5);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_empty_dragon_arena_does_not_wait_for_distant_regions()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.create_world("arena".into(), Dimension::THE_END);
    assert!(world.dragon_fight.is_some());
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let route = world.regions().region_at(chunks[1]).unwrap();
    let held = world.regions().owner(route)?.begin(route).await?;
    tokio::time::timeout(Duration::from_secs(5), world.finish_world_tick()).await??;
    drop(held);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn pending_lightning_expires_in_ordinary_rain_while_a_region_is_busy()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let route = world.regions().region_at(chunks[1]).unwrap();
    let held = world.regions().owner(route)?.begin(route).await?;
    let mut ticks = RegionalTicks {
        gameplay: RegionalGameplay::new(&world),
        ..RegionalTicks::default()
    };
    ticks.gameplay.lightning.push(chunks[0]);
    world.update_weather(|weather| ((), weather.set_weather_parameters(0, 100, true, false)))?;
    tokio::time::timeout(Duration::from_secs(5), ticks.reap(Some(Instant::now()))).await??;
    assert!(ticks.is_idle());
    drop(held);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn cancelling_a_drain_keeps_deferred_steps_until_their_owners_are_ready()
-> Result<(), Box<dyn std::error::Error>> {
    use futures::FutureExt;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let owner = world
        .regions()
        .owner(world.regions().region_at(chunks[1]).unwrap())?;
    let held = owner.begin(owner.route()).await?;
    let before = world.raids.lock().unwrap().tick_counter;
    let mut ticks = world.regional_ticks.lock().await;
    ticks.tick_raids(&world).await?;
    let step = world.prepare_special_spawners(true).unwrap();
    ticks.gameplay.pending().enqueue(step);
    drop(ticks);
    assert!(world.save_for_unload().now_or_never().is_none());
    let mut ticks = world.regional_ticks.lock().await;
    assert!(!ticks.closed);
    assert_eq!(ticks.gameplay.pending().spawners.len(), 1);
    assert_eq!(ticks.gameplay.pending().raids, 1);
    drop(held);
    let (send, receive) = tokio::sync::oneshot::channel();
    ticks
        .submit(
            None,
            std::iter::once(Vec::new()),
            Instant::now(),
            |turns| async move {
                receive.await.unwrap();
                turns[0].complete();
                Ok(())
            },
        )
        .await?;
    ticks.reap(Some(Instant::now())).await?;
    assert!(!ticks.frames.is_empty());
    assert!(ticks.gameplay.is_idle());
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
    send.send(()).unwrap();
    ticks.reap(None).await?;
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
    drop(ticks);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_drain_keeps_the_admitted_replay_visible_until_it_finishes()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let before = world.raids.lock().unwrap().tick_counter;
    let mut ticks = RegionalTicks {
        gameplay: RegionalGameplay::new(&world),
        ..RegionalTicks::default()
    };
    ticks.gameplay.pending().raids = 1;
    let pending = ticks.gameplay.pending.clone();
    let (entered, locked) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let blocked = world.clone();
    let gate = tokio::task::spawn_blocking(move || {
        let _guard = blocked.raids_tick_lock.lock().unwrap();
        entered.send(()).unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(5));
    });
    locked.await?;
    let mut drain = Box::pin(ticks.reap(None));
    tokio::select! {
        result = &mut drain => panic!("drain finished while the raid was still blocked: {result:?}"),
        () = async {
            while pending.lock().unwrap().raids != 0 {
                tokio::task::yield_now().await;
            }
        } => {}
    }
    drop(drain);
    let idle = ticks.is_idle();
    let mut second = Box::pin(ticks.reap(None));
    let waiting = futures::poll!(&mut second).is_pending();
    release.send(())?;
    gate.await?;
    assert!(
        !idle && waiting,
        "lost the admitted raid after its waiter left"
    );
    tokio::time::timeout(Duration::from_secs(5), second).await??;
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
    assert!(ticks.is_idle());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_tick_replays_at_most_one_extra_raid_and_one_extra_spawner_step()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let before = world.raids.lock().unwrap().tick_counter;
    let mut ticks = RegionalTicks {
        gameplay: RegionalGameplay::new(&world),
        ..RegionalTicks::default()
    };
    let step = world.prepare_special_spawners(true).unwrap();
    ticks.gameplay.pending().raids = 5;
    for _ in 0..5 {
        ticks.gameplay.pending().enqueue(step);
    }
    ticks.reap(Some(Instant::now())).await?;
    ticks.tick_raids(&world).await?;
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 2);
    assert_eq!(ticks.gameplay.pending().raids, 4);
    assert_eq!(ticks.gameplay.pending().spawners[0].1, 4);
    ticks.reap(None).await?;
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 6);
    assert!(ticks.is_idle());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn replay_gets_a_turn_when_busy_regions_alternate() -> Result<(), Box<dyn std::error::Error>>
{
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let [left, right] = chunks.map(|chunk| {
        let route = world.regions().region_at(chunk).unwrap();
        world.regions().owner(route).unwrap()
    });
    let before = world.raids.lock().unwrap().tick_counter;
    let mut ticks = RegionalTicks::default();
    let first = left.begin(left.route()).await?;
    ticks.tick_raids(&world).await?;
    ticks
        .gameplay
        .pending()
        .enqueue(world.prepare_special_spawners(true).unwrap());
    let second = right.begin(right.route()).await?;
    drop(first);
    let mut turn = Box::pin(ticks.reap(Some(Instant::now() + Duration::from_secs(1))));
    assert!(
        futures::poll!(&mut turn).is_pending(),
        "a second busy owner postponed replay again"
    );
    drop(second);
    tokio::time::timeout(Duration::from_secs(2), turn).await??;
    assert!(ticks.is_idle());
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_stalled_owner_cannot_keep_a_fair_replay_reservation()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let [left, right] = chunks.map(|chunk| {
        let route = world.regions().region_at(chunk).unwrap();
        world.regions().owner(route).unwrap()
    });
    let before = world.raids.lock().unwrap().tick_counter;
    let mut ticks = RegionalTicks::default();
    let first = left.begin(left.route()).await?;
    ticks.tick_raids(&world).await?;
    let stalled = right.begin(right.route()).await?;
    drop(first);
    let deadline = Instant::now() + Duration::from_millis(15);
    tokio::time::timeout(Duration::from_secs(2), ticks.reap(Some(deadline))).await??;
    let ready = tokio::time::timeout(Duration::from_secs(2), left.begin(left.route())).await??;
    let completed = left.completed_operations();
    drop(ready);
    let retry = Instant::now() + Duration::from_secs(5);
    tokio::time::timeout(Duration::from_millis(500), ticks.reap(Some(retry))).await??;
    assert_eq!(left.completed_operations(), completed + 1);
    assert_eq!(ticks.gameplay.pending().raids, 1);
    drop(stalled);
    ticks.reap(None).await?;
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn blocked_replay_leaves_other_owners_available_for_their_planned_turns()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let [left, right] = chunks.map(|chunk| {
        let route = world.regions().region_at(chunk).unwrap();
        world.regions().owner(route).unwrap()
    });
    let mut ticks = RegionalTicks::default();
    let spawners = world.prepare_special_spawners(true).unwrap();
    // The scheduler orders owners by identity.
    for (busy, ready) in [(&left, &right), (&right, &left)] {
        let held = busy.begin(busy.route()).await?;
        let completed = ready.completed_operations();
        let before = world.raids.lock().unwrap().tick_counter;
        ticks.tick_raids(&world).await?;
        ticks.gameplay.pending().enqueue(spawners);
        ticks.reap(Some(Instant::now())).await?;
        ticks.gameplay.replay(&world, GameplayStep::Spawner).await?;
        assert_eq!(ready.completed_operations(), completed);
        assert_eq!(ticks.gameplay.pending().raids, 1);
        assert_eq!(ticks.gameplay.pending().spawners[0].1, 1);
        drop(held);
        ticks.reap(Some(Instant::now())).await?;
        assert!(ticks.is_idle());
        assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn pending_raids_survive_a_busy_region_without_blocking_replay()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks = load_distant_chunks(&world);
    world.level.maintain_regions_for(chunks).await?;
    let owner = world
        .regions()
        .owner(world.regions().region_at(chunks[1]).unwrap())?;
    let held = owner.begin(owner.route()).await?;
    let mut ticks = RegionalTicks::default();
    let before = world.raids.lock().unwrap().tick_counter;
    tokio::time::timeout(Duration::from_secs(5), async {
        ticks.tick_raids(&world).await?;
        ticks.reap(Some(Instant::now())).await
    })
    .await??;
    assert!(!ticks.is_idle());
    assert_eq!(world.raids.lock().unwrap().tick_counter, before);
    drop(held);
    ticks.reap(Some(Instant::now())).await?;
    assert!(ticks.is_idle());
    assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_unpublished_cell_keeps_its_events_without_waiting_for_another_region()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let [near, far] = load_distant_chunks(&world);
    world.level.maintain_regions_for([far]).await?;
    assert!(world.regions().region_at(near).is_none());
    let owner = world
        .regions()
        .owner(world.regions().region_at(far).unwrap())?;
    let held = owner.begin(owner.route()).await?;
    let unloaded = Vector2::new(512, 0);
    *world.active_chunks.write().unwrap() = Arc::new([near, far, unloaded].into_iter().collect());
    world.add_synced_block_event(BlockPos::new(8, 64, 8), &pumpkin_data::Block::STONE, 0, 0);
    world.add_synced_block_event(
        BlockPos::new(8192, 64, 8),
        &pumpkin_data::Block::STONE,
        0,
        0,
    );
    tokio::time::timeout(
        Duration::from_secs(5),
        world.tick_block_events(&DeferredRegions::default()),
    )
    .await??;
    assert_eq!(world.synced_block_event_queue.lock().unwrap().len(), 2);
    drop(held);
    world.level.maintain_regions_for([near]).await?;
    world.tick_block_events(&DeferredRegions::default()).await?;
    assert_eq!(world.synced_block_event_queue.lock().unwrap().len(), 1);
    world
        .level
        .loaded_chunks
        .insert(unloaded, ChunkData::empty_sync(unloaded.x, unloaded.y));
    world.level.maintain_regions_for([unloaded]).await?;
    world.tick_block_events(&DeferredRegions::default()).await?;
    assert!(world.synced_block_event_queue.lock().unwrap().is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn shutdown_reports_a_late_failure_and_closes_storage() {
    let folder = tempfile::tempdir().unwrap();
    let server = test_support::regional_server(&folder).await.unwrap();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut ticks = world.regional_ticks.lock().await;
    let (send, receive) = tokio::sync::oneshot::channel();
    ticks
        .submit(
            None,
            std::iter::once(Vec::new()),
            Instant::now(),
            |_| async move {
                receive.await.unwrap();
                Err(SchedulerError::Stopped.into())
            },
        )
        .await
        .unwrap();
    assert!(!ticks.is_idle());
    send.send(()).unwrap();
    drop(ticks);
    let error = world.shutdown().await.unwrap_err();
    assert!(error.contains("Regional tick failed"), "{error}");
    assert!(world.regional_ticks.lock().await.is_idle());
    assert!(world.regions().is_closed());
    server.shutdown().await;
}

#[tokio::test]
async fn a_retryable_turn_error_cannot_hide_a_worker_failure() {
    use futures::FutureExt;
    let mut ticks = RegionalTicks::default();
    let (first, transient) = tokio::sync::oneshot::channel::<TickResult>();
    let (last, failure) = tokio::sync::oneshot::channel();
    for result in [transient, failure] {
        ticks
            .submit(
                None,
                std::iter::once(Vec::new()),
                Instant::now(),
                |_| async move { result.await.unwrap() },
            )
            .await
            .unwrap();
    }
    first
        .send(Err(RegionAccessError::Unavailable { x: 1, z: 2 }))
        .unwrap();
    while !ticks.frames[0].task.is_finished() {
        tokio::task::yield_now().await;
    }
    assert!(ticks.reap(None).now_or_never().is_none());
    last.send(Err(
        SchedulerError::Backend("test worker failure".into()).into()
    ))
    .unwrap();
    assert!(matches!(
        ticks.reap(None).await,
        Err(RegionAccessError::Scheduler(SchedulerError::Backend(_)))
    ));
    ticks.reap(None).await.unwrap();
}

#[tokio::test]
async fn cancelling_a_drain_preserves_an_already_collected_failure() {
    use futures::FutureExt;

    let mut ticks = RegionalTicks::default();
    let (fail, first) = tokio::sync::oneshot::channel::<TickResult>();
    let (finish, second) = tokio::sync::oneshot::channel();
    for result in [first, second] {
        ticks
            .submit(
                None,
                std::iter::once(Vec::new()),
                Instant::now(),
                |_| async move { result.await.unwrap() },
            )
            .await
            .unwrap();
    }
    fail.send(Err(SchedulerError::Stopped.into())).unwrap();
    while !ticks.frames[0].task.is_finished() {
        tokio::task::yield_now().await;
    }
    assert!(ticks.reap(None).now_or_never().is_none());
    assert_eq!(ticks.frames.len(), 1);
    finish.send(Ok(())).unwrap();
    assert!(matches!(
        ticks.reap(None).await,
        Err(RegionAccessError::Scheduler(SchedulerError::Stopped))
    ));
    ticks.reap(None).await.unwrap();
}

#[tokio::test]
async fn cancelling_direct_shutdown_keeps_storage_closing_and_transfers_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let other = server.create_world("other".into(), Dimension::OVERWORLD);
    let (finish, wait) = tokio::sync::oneshot::channel();
    world
        .regional_ticks
        .lock()
        .await
        .submit(
            None,
            std::iter::once(Vec::new()),
            Instant::now(),
            |_| async move {
                wait.await.unwrap();
                Ok(())
            },
        )
        .await?;
    let mut close = Box::pin(world.shutdown());
    assert!(futures::poll!(&mut close).is_pending());
    drop(close);
    let blocked = other.admit_transfer(&world).is_none();
    finish.send(()).unwrap();
    assert!(blocked, "cancelling the waiter reopened a retired world");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !world.regions().is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_player_keeps_the_original_chunk_budget_across_cache_rotation()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector3::Vector3;
    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Delayed")?;
    player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    player.set_client_loaded(true);
    let chunks = [Vector2::new(0, 0), Vector2::new(1, 0), Vector2::new(2, 0)];
    for pos in chunks {
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
    }
    {
        let mut sender = player.chunk_sender.lock().unwrap();
        sender.desired_rate = 3.;
        for pos in chunks {
            sender.enqueue_chunk(pos);
        }
    }
    world.level.maintain_regions_for(chunks).await?;
    let route = world
        .regions()
        .region_at(chunks[0])
        .ok_or("Missing region")?;
    let held = world.regions().owner(route)?.begin(route).await?;
    let mut ticks = world.regional_ticks.lock().await;
    let mut deferred = DeferredRegions::default();
    let now = Instant::now();
    let time = RegionTickTime {
        scheduled: now,
        now,
        interval: Duration::from_millis(5),
    };
    world.encoded_chunk_cache.clear();
    let _ = world
        .tick_player_groups(&server, &mut ticks, &mut deferred, time, false)
        .await?;
    assert!(!deferred.is_empty());
    // Another region can clear the cache before the late player resumes.
    world.encoded_chunk_cache.clear();
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), ticks.reap(None)).await??;
    drop(ticks);
    let (sent, pending, quota) = {
        let sender = player.chunk_sender.lock().unwrap();
        (
            sender.is_chunk_sent(&chunks[0]),
            sender.pending_chunks.len(),
            sender.send_quota,
        )
    };
    assert!(sent);
    assert_eq!((pending, quota), (2, 2.));
    server.shutdown().await;
    Ok(())
}
