use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use pumpkin_data::{
    Block,
    block_properties::{BedPart, WheatLikeProperties, WhiteBedLikeProperties},
    dimension::Dimension,
    entity::{EntityStatus, EntityType},
    environment_attribute::Activity,
    game_event::GameEvent,
    item::Item,
    item_stack::ItemStack,
    packet::clientbound::play::{ENTITY_EVENT, SOUND},
    poi_type::PoiType,
    villager::VillagerProfession,
};
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::{chunk::ChunkData, cylindrical_chunk_iterator::Cylindrical, world::BlockFlags};

use super::{
    OneShot,
    interact::villager_make_love::VillagerMakeLove,
    job_site::{acquire_poi, assign_profession_from_job_site},
    timed::Timed,
    work::harvest_farmland::HarvestFarmland,
};
use crate::{
    entity::{
        Entity, EntityBase,
        ageable::AgeableMob,
        ai::{
            brain::{
                Brain,
                activity::ActivityData,
                memory::{GlobalPos, nearest_visible::NearestVisibleLivingEntities, types},
            },
            test_support::{java_sound_recipient, server, wait_for_java_packets},
        },
        mob::Mob,
        passive::villager::{VillagerData, VillagerEntity, VillagerType},
    },
    plugin::{
        BoxFuture, EventRwHandler, Payload,
        api::events::{
            EventPriority, block::block_break::BlockBreakEvent,
            entity::entity_spawn::EntitySpawnEvent, world::generic_game::GenericGameEvent,
        },
        server::packet::PacketSentEvent,
    },
    server::Server,
    world::World,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Listener<F>(F);

impl<E: Payload, F: Fn(&mut E) + Send + Sync> EventRwHandler<E> for Listener<F> {
    fn handle<'a>(&'a self, _server: &'a Arc<Server>, event: &'a mut E) -> BoxFuture<'a, ()> {
        Box::pin(async move { (self.0)(event) })
    }
}

fn entity_status(event: &PacketSentEvent) -> Option<(i32, i8)> {
    if event.packet_id != ENTITY_EVENT.0 {
        return None;
    }
    let [a, b, c, d, status] = event.payload.as_ref() else {
        return None;
    };
    Some((
        i32::from_be_bytes([*a, *b, *c, *d]),
        i8::from_be_bytes([*status]),
    ))
}

fn read_brain<T: Send + 'static>(
    body: &Arc<VillagerEntity>,
    read: impl FnOnce(&mut Brain) -> T + Send + 'static,
) -> Option<T> {
    let (send, receive) = mpsc::channel();
    let body = body.clone();
    std::thread::spawn(move || {
        let observed = body.get_mob_entity().with_brain(body.as_ref(), read);
        let _ = send.send(observed);
    });
    receive.recv_timeout(Duration::from_secs(3)).ok()
}

fn prepare_world(world: &Arc<World>) {
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    for x in 2..=13 {
        for z in 2..=13 {
            world.set_block_state(
                &BlockPos::new(x, 63, z),
                Block::STONE.default_state.id,
                BlockFlags::empty(),
            );
        }
    }
}

fn place_bed(world: &Arc<World>, pos: BlockPos) {
    let mut state = WhiteBedLikeProperties::from_state_id(Block::WHITE_BED.default_state.id);
    state.part = BedPart::Head;
    world.set_block_state(
        &pos,
        state.to_state_id(&Block::WHITE_BED),
        BlockFlags::empty(),
    );
    lock(&world.portal_poi).add_poi(pos, PoiType::Home);
}

fn villager(world: &Arc<World>, x: i32, z: i32) -> Arc<VillagerEntity> {
    let pos = Vector3::new(f64::from(x) + 0.5, 64.0, f64::from(z) + 0.5);
    let villager = VillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::VILLAGER));
    villager.get_entity().on_ground.store(true, Relaxed);
    world.add_entity_silent(villager.clone());
    villager
}

fn tick(world: &World, villager: &VillagerEntity, time: i64) {
    lock(&world.level_time).world_age = time;
    villager.get_mob_entity().tick_brain(villager);
}

fn watch_chunk(
    server: &Arc<Server>,
    world: &Arc<World>,
) -> TestResult<(Arc<crate::entity::player::Player>, tokio::io::DuplexStream)> {
    let (player, peer) = java_sound_recipient(server, world, "VillagerTest")?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 8.5));
    let chunk = Vector2::new(0, 0);
    player.watched_section.store(Cylindrical::new(
        chunk,
        std::num::NonZeroU8::new(8).ok_or("Missing view distance")?,
    ));
    lock(&player.chunk_sender).mark_sent_out_of_band(chunk);
    Ok((player, peer))
}

fn profession(villager: &VillagerEntity) -> VillagerProfession {
    lock(&villager.villager_data).profession_enum()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn villager_poi_status_exposes_committed_memory_and_ticket() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    prepare_world(&world);
    let (player, mut peer) = watch_chunk(&server, &world)?;
    let body = villager(&world, 7, 8);
    assert!(world.is_tracked_by_any_player(body.get_entity()));

    let pos = BlockPos::new(8, 64, 8);
    let site = GlobalPos::new(&Dimension::OVERWORLD, pos);
    place_bed(&world, pos);
    let seen = Arc::new(Mutex::new(Vec::new()));
    server.plugin_manager.register_blocking(
        Arc::new(Listener({
            let body = body.clone();
            let seen = seen.clone();
            let world = world.clone();
            move |event: &mut PacketSentEvent| {
                let Some((entity_id, status)) = entity_status(event) else {
                    return;
                };
                if entity_id == body.get_entity().entity_id
                    && status == EntityStatus::VillagerHappy as i8
                {
                    let memory = read_brain(&body, |brain| brain.get(types::HOME).copied());
                    let ticket_claimed = world
                        .portal_poi
                        .try_lock()
                        .ok()
                        .map(|mut pois| !pois.acquire_ticket(&pos));
                    lock(&seen).push((memory.flatten(), ticket_claimed));
                }
            }
        })),
        EventPriority::Normal,
        None,
    );

    let mut brain = Brain::default();
    brain.add_activity(ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![Box::new(acquire_poi::create(
            |poi| poi == PoiType::Home,
            types::HOME,
            types::HOME,
            false,
            Some(|| (EntityStatus::VillagerHappy, ActorEventID::VillagerHappy)),
            |world, pos| world.get_block(&pos) == &Block::WHITE_BED,
        ))],
    ));
    body.get_mob_entity().set_brain(brain);
    tick(&world, &body, 100);
    wait_for_java_packets(&player, &mut peer).await?;
    assert!(lock(&seen).is_empty());
    tick(&world, &body, 140);
    wait_for_java_packets(&player, &mut peer).await?;
    assert_eq!(*lock(&seen), [(Some(site), Some(true))]);

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn villager_profession_commits_in_the_same_tick_as_job_site() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    prepare_world(&world);
    let (player, mut peer) = watch_chunk(&server, &world)?;
    let body = villager(&world, 7, 8);
    let pos = BlockPos::new(8, 64, 8);
    let site = GlobalPos::new(&Dimension::OVERWORLD, pos);
    world.set_block_state(&pos, Block::COMPOSTER.default_state.id, BlockFlags::empty());
    lock(&world.portal_poi).add(pos, "minecraft:farmer");

    let seen = Arc::new(Mutex::new(Vec::new()));
    server.plugin_manager.register_blocking(
        Arc::new(Listener({
            let body = body.clone();
            let seen = seen.clone();
            move |event: &mut PacketSentEvent| {
                let Some((entity_id, status)) = entity_status(event) else {
                    return;
                };
                if entity_id != body.get_entity().entity_id
                    || status != EntityStatus::VillagerHappy as i8
                {
                    return;
                }
                let state = read_brain(&body, |brain| {
                    (
                        brain.get(types::POTENTIAL_JOB_SITE).copied(),
                        brain.get(types::JOB_SITE).copied(),
                    )
                });
                lock(&seen).push(state);
            }
        })),
        EventPriority::Normal,
        None,
    );

    let same_tick = Arc::new(Mutex::new(Vec::new()));
    let mut brain = Brain::default();
    brain.add_activity(ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![
            Box::new(assign_profession_from_job_site::create()),
            Box::new(OneShot::new("ObserveProfession", Vec::new(), {
                let same_tick = same_tick.clone();
                let body = body.clone();
                move |_| {
                    lock(&same_tick).push(profession(&body));
                    true
                }
            })),
        ],
    ));
    brain.set(types::POTENTIAL_JOB_SITE, site);
    body.get_mob_entity().set_brain(brain);
    assert_eq!(profession(&body), VillagerProfession::None);
    tick(&world, &body, 100);
    assert_eq!(profession(&body), VillagerProfession::Farmer);
    assert_eq!(*lock(&same_tick), [VillagerProfession::Farmer]);

    wait_for_java_packets(&player, &mut peer).await?;
    assert_eq!(*lock(&seen), [Some((None, Some(site)))]);

    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn villager_keeps_saved_job_site_on_first_tick() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    prepare_world(&world);

    for (z, xp) in [(6, 0), (10, 2)] {
        let pos = BlockPos::new(8, 64, z);
        let site = GlobalPos::new(&Dimension::OVERWORLD, pos);
        world.set_block_state(&pos, Block::COMPOSTER.default_state.id, BlockFlags::empty());
        assert!(lock(&world.portal_poi).acquire_ticket(&pos));

        let loaded = villager(&world, 7, z);
        let farmer = VillagerEntity::new(Entity::new(
            world.clone(),
            loaded.get_entity().pos.load(),
            &EntityType::VILLAGER,
        ));
        farmer.set_villager_data(VillagerData::new(
            VillagerType::Plains,
            VillagerProfession::Farmer,
            1,
        ));
        farmer.xp.store(xp, Relaxed);
        farmer.get_mob_entity().with_brain(&*farmer, |brain| {
            brain.set(types::JOB_SITE, site);
        });
        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
        farmer.write_custom_nbt(&mut nbt);
        loaded.read_custom_nbt(&nbt);
        tick(&world, &loaded, 100);
        loaded.get_mob_entity().with_brain(&*loaded, |brain| {
            assert_eq!(brain.get(types::JOB_SITE), Some(&site));
        });
        assert_eq!(profession(&loaded), VillagerProfession::Farmer);
        assert!(!lock(&world.portal_poi).acquire_ticket(&pos));

        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::empty());
        tick(&world, &loaded, 101);
        loaded.get_mob_entity().with_brain(&*loaded, |brain| {
            assert!(brain.get(types::JOB_SITE).is_none());
        });
        let expected = if xp == 0 {
            VillagerProfession::None
        } else {
            VillagerProfession::Farmer
        };
        assert_eq!(profession(&loaded), expected);
    }
    server.shutdown().await;
    Ok(())
}

type PlantingObservation = (Option<bool>, bool, Option<u8>);

#[derive(Default)]
struct HarvestObservations {
    mode: AtomicU8,
    seen: Mutex<Vec<PlantingObservation>>,
    breaks: Mutex<Vec<Option<bool>>>,
    stages: Mutex<Vec<Option<GameEvent>>>,
}

fn observe_harvest(
    server: &Server,
    world: &Arc<World>,
    body: &Arc<VillagerEntity>,
    pos: BlockPos,
) -> Arc<HarvestObservations> {
    let observations = Arc::new(HarvestObservations::default());
    server.plugin_manager.register_blocking(
        Arc::new(Listener({
            let observations = observations.clone();
            let body = body.clone();
            let world = world.clone();
            move |event: &mut GenericGameEvent| {
                if event.position != pos.to_centered_f64() {
                    return;
                }
                let kind = GameEvent::from_name(&event.event_key);
                if matches!(kind, Some(GameEvent::BlockPlace | GameEvent::BlockDestroy)) {
                    lock(&observations.stages).push(kind);
                }
                if kind != Some(GameEvent::BlockPlace) {
                    return;
                }
                let committed = read_brain(&body, |brain| {
                    brain.has_memory_value(types::WALK_TARGET.id())
                });
                let wheat = world.get_block(&pos) == &Block::WHEAT;
                let count = body.inventory.try_lock().ok().map(|mut inventory| {
                    let count = inventory[0].item_count;
                    if observations.mode.load(Relaxed) == 1 {
                        inventory[0] = ItemStack::new(2, &Item::WHEAT_SEEDS);
                    } else if observations.mode.load(Relaxed) == 2 {
                        inventory[0].item_count += 1;
                    }
                    count
                });
                lock(&observations.seen).push((committed, wheat, count));
            }
        })),
        EventPriority::Normal,
        None,
    );
    server.plugin_manager.register_blocking(
        Arc::new(Listener({
            let observations = observations.clone();
            move |event: &mut PacketSentEvent| {
                if event.packet_id == SOUND.0 {
                    lock(&observations.stages).push(None);
                }
            }
        })),
        EventPriority::Normal,
        None,
    );
    server.plugin_manager.register_blocking(
        Arc::new(Listener({
            let observations = observations.clone();
            let body = body.clone();
            let world = world.clone();
            move |event: &mut BlockBreakEvent| {
                if event.block_position != pos {
                    return;
                }
                let committed = read_brain(&body, |brain| {
                    brain.has_memory_value(types::WALK_TARGET.id())
                });
                lock(&observations.breaks).push(committed);
                let mode = observations.mode.load(Relaxed);
                event.cancelled = mode == 3;
                if mode == 5 {
                    world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::empty());
                }
            }
        })),
        EventPriority::Normal,
        None,
    );

    observations
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn villager_harvest_dispatches_outside_locks_and_debits_the_original_seed() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    prepare_world(&world);
    let (player, mut peer) = watch_chunk(&server, &world)?;
    let pos = BlockPos::new(8, 64, 8);
    let body = villager(&world, 8, 8);
    body.set_villager_data(VillagerData::new(
        VillagerType::Plains,
        VillagerProfession::Farmer,
        1,
    ));
    world.set_block_state(
        &pos.down(),
        Block::FARMLAND.default_state.id,
        BlockFlags::empty(),
    );

    let observations = observe_harvest(&server, &world, &body, pos);
    let mature = WheatLikeProperties { age: 7 }.to_state_id(&Block::WHEAT);
    for (scenario, initial, final_state, count) in [
        (3, mature, mature, 3),
        (4, mature, Block::AIR.default_state.id, 3),
        (5, mature, Block::STONE.default_state.id, 3),
        (
            0,
            Block::AIR.default_state.id,
            Block::WHEAT.default_state.id,
            2,
        ),
        (
            1,
            Block::AIR.default_state.id,
            Block::WHEAT.default_state.id,
            2,
        ),
        (
            2,
            Block::AIR.default_state.id,
            Block::WHEAT.default_state.id,
            3,
        ),
    ] {
        observations.mode.store(scenario, Relaxed);
        world.set_block_state(&pos, initial, BlockFlags::empty());
        lock(&body.inventory)[0] = ItemStack::new(3, &Item::WHEAT_SEEDS);
        let mut brain = Brain::default();
        brain.add_activity(ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![Box::new(Timed::new(HarvestFarmland::new()))],
        ));
        brain.set(
            types::SECONDARY_JOB_SITE,
            vec![GlobalPos::new(&Dimension::OVERWORLD, pos)],
        );
        body.get_mob_entity().set_brain(brain);
        tick(&world, &body, 100);
        assert_eq!(world.get_block_state(&pos).id, final_state);
        assert_eq!(lock(&body.inventory)[0].item_count, count);
        wait_for_java_packets(&player, &mut peer).await?;
    }
    assert_eq!(*lock(&observations.breaks), [Some(true); 3]);
    assert_eq!(*lock(&observations.seen), [(Some(true), true, Some(3)); 3]);

    assert_eq!(
        *lock(&observations.stages),
        [
            Some(GameEvent::BlockDestroy),
            Some(GameEvent::BlockPlace),
            None,
            Some(GameEvent::BlockPlace),
            None,
            Some(GameEvent::BlockPlace),
            None
        ],
    );
    server.shutdown().await;
    Ok(())
}

const VETO_BIRTH: u8 = 0;
const REPLACE_PARENT_BRAIN: u8 = 1;
const NO_FREE_BED: u8 = 2;

type SpawnObservation = (i32, Option<bool>, i32, i32);

#[derive(Default)]
struct BirthObservations {
    mode: AtomicU8,
    spawns: Mutex<Vec<SpawnObservation>>,
    statuses: Mutex<Vec<(i32, i8)>>,
}

fn observe_birth(
    server: &Server,
    body: &Arc<VillagerEntity>,
    partner: &Arc<VillagerEntity>,
) -> Arc<BirthObservations> {
    let observations = Arc::new(BirthObservations::default());
    server.plugin_manager.register_blocking(
        Arc::new(Listener({
            let observations = observations.clone();
            let body = body.clone();
            let partner = partner.clone();
            move |event: &mut EntitySpawnEvent| {
                let readable = read_brain(&body, |brain| {
                    brain.has_memory_value(types::BREED_TARGET.id())
                });
                lock(&observations.spawns).push((
                    event.entity_id,
                    readable,
                    body.get_age(),
                    partner.get_age(),
                ));
                match observations.mode.load(Relaxed) {
                    VETO_BIRTH => event.cancelled = true,
                    REPLACE_PARENT_BRAIN if readable == Some(true) => {
                        body.get_mob_entity().set_brain(Brain::default());
                    }
                    _ => {}
                }
            }
        })),
        EventPriority::Normal,
        None,
    );
    server.plugin_manager.register_blocking(
        Arc::new(Listener({
            let observations = observations.clone();
            move |event: &mut PacketSentEvent| {
                if let Some((entity_id, status)) = entity_status(event) {
                    lock(&observations.statuses).push((entity_id, status));
                }
            }
        })),
        EventPriority::Normal,
        None,
    );

    observations
}

fn prepare_parents(body: &VillagerEntity, partner: &Arc<VillagerEntity>) {
    body.set_age(0);
    partner.set_age(0);
    body.food_level.store(12, Relaxed);
    partner.food_level.store(12, Relaxed);
    let mut brain = Brain::default();
    brain.add_activity(ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![Box::new(Timed::new(VillagerMakeLove::new()))],
    ));
    brain.register_memory(types::LOOK_TARGET.id());
    brain.register_memory(types::WALK_TARGET.id());
    brain.set(types::BREED_TARGET, partner.clone());
    brain.set(
        types::NEAREST_VISIBLE_LIVING_ENTITIES,
        NearestVisibleLivingEntities::new(vec![partner.clone()]),
    );
    body.get_mob_entity().set_brain(brain);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn villager_birth_veto_releases_bed_and_keeps_parent_cooldown() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    prepare_world(&world);
    let (player, mut peer) = watch_chunk(&server, &world)?;
    let body = villager(&world, 7, 8);
    let partner = villager(&world, 7, 9);
    let bed = BlockPos::new(9, 64, 8);
    place_bed(&world, bed);
    let observations = observe_birth(&server, &body, &partner);

    for (index, scenario) in [VETO_BIRTH, REPLACE_PARENT_BRAIN, NO_FREE_BED]
        .into_iter()
        .enumerate()
    {
        observations.mode.store(scenario, Relaxed);
        lock(&observations.statuses).clear();
        prepare_parents(&body, &partner);
        tick(&world, &body, 100);
        wait_for_java_packets(&player, &mut peer).await?;
        assert!(lock(&observations.statuses).starts_with(&[
            (
                partner.get_entity().entity_id,
                EntityStatus::InLoveHearts as i8
            ),
            (
                body.get_entity().entity_id,
                EntityStatus::InLoveHearts as i8
            ),
        ]));
        for time in 375..=424 {
            tick(&world, &body, time);
            if body.food_level.load(Relaxed) == 0 {
                break;
            }
        }
        assert_eq!(body.food_level.load(Relaxed), 0);
        assert_eq!(partner.food_level.load(Relaxed), 0);
        wait_for_java_packets(&player, &mut peer).await?;

        if scenario == NO_FREE_BED {
            assert_eq!(lock(&observations.spawns).len(), index);
            assert!(lock(&observations.statuses).ends_with(&[
                (
                    partner.get_entity().entity_id,
                    EntityStatus::VillagerAngry as i8
                ),
                (
                    body.get_entity().entity_id,
                    EntityStatus::VillagerAngry as i8
                ),
            ]));
            continue;
        }

        let (id, readable, age, partner_age) = lock(&observations.spawns)[index];
        assert_eq!((readable, age, partner_age), (Some(true), 6000, 6000));
        if scenario == VETO_BIRTH {
            assert!(world.get_entity_by_id(id).is_none());
            assert!(
                lock(&observations.statuses)
                    .iter()
                    .all(|(entity_id, _)| *entity_id != id)
            );
            let mut pois = lock(&world.portal_poi);
            assert!(pois.acquire_ticket(&bed));
            pois.release(&bed);
        } else {
            let child = world.get_entity_by_id(id).ok_or("Missing villager child")?;
            let child = child.get_mob().ok_or("Missing villager Brain")?;
            let home = child
                .get_mob_entity()
                .with_brain(child, |brain| brain.get(types::HOME).copied());
            assert_eq!(home, Some(GlobalPos::new(&Dimension::OVERWORLD, bed)));
            assert_eq!(
                lock(&observations.statuses).last(),
                Some(&(id, EntityStatus::LoveHearts as i8))
            );
            assert!(!lock(&world.portal_poi).acquire_ticket(&bed));
        }
    }

    server.shutdown().await;
    Ok(())
}
