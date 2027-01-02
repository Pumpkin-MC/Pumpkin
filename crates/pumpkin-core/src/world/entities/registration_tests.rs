use crate::{
    entity::{Entity, EntityBase, ai::test_support, passive::cow::CowEntity},
    net::java::JavaClient,
    world::natural_spawner::SpawnState,
};
use bytes::Bytes;
use pumpkin_data::{dimension::Dimension, entity::EntityType};
use pumpkin_util::math::{boundingbox::BoundingBox, vector2::Vector2, vector3::Vector3};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};

struct Probe {
    entity: Entity,
    lookups: AtomicUsize,
    removed_on_spawn: AtomicBool,
}

impl Probe {
    fn new(world: &Arc<crate::world::World>, x: f64) -> Arc<Self> {
        Arc::new(Self {
            entity: Entity::new(world.clone(), Vector3::new(x, 64., 8.), &EntityType::COW),
            lookups: AtomicUsize::new(0),
            removed_on_spawn: AtomicBool::new(false),
        })
    }
}

impl EntityBase for Probe {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn get_mob(&self) -> Option<&dyn crate::entity::mob::Mob> {
        self.lookups.fetch_add(1, Relaxed);
        None
    }

    fn send_java_spawn_packets(&self, _: &JavaClient, _: &mut dyn FnMut(Bytes)) {
        let world = self.entity.world.load();
        let registered = world.get_entity_by_id(self.entity.entity_id).is_some();
        world.remove_entity(self);
        self.removed_on_spawn.store(registered, Relaxed);
        world.add_entity_silent(Arc::new(Entity::from_uuid(
            self.entity.entity_uuid,
            Arc::clone(&world),
            self.entity.pos.load(),
            &EntityType::COW,
        )));
    }
}

#[tokio::test]
async fn a_spawn_observer_can_remove_the_entity_before_its_first_packet()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, _peer) = test_support::java_sound_recipient(&server, &world, "Watcher")?;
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

    for claimed in [true, false] {
        let probe = Probe::new(&world, 8.);
        if claimed {
            assert!(world.add_entity_silent(probe.clone()));
        } else {
            world.spawn_entity_non_save(probe.clone());
        }
        assert!(probe.entity.is_removed());
        assert!(world.get_entity_by_id(probe.entity.entity_id).is_none());
        assert!(
            !world
                .entity_tracker
                .has_entity_with_id(probe.entity.entity_id)
        );
        assert!(probe.removed_on_spawn.load(Relaxed));
        let replacement = world
            .get_entity_by_uuid(probe.entity.entity_uuid)
            .ok_or("the observer could not reuse the retired UUID")?;
        assert_ne!(replacement.get_entity().entity_id, probe.entity.entity_id);
        world.remove_entity(replacement.as_ref());
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn final_placement_cannot_publish_an_entity_it_just_removed()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8., 64., 8.),
        &EntityType::COW,
    ));
    assert!(!world.spawn_entity_with(cow.clone(), || {
        world.remove_entity(cow.as_ref());
        true
    }));
    assert!(world.entities.load().is_empty());
    assert!(
        !world
            .entity_tracker
            .has_entity_with_id(cow.get_entity().entity_id)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_detached_entity_releases_its_spawn_count_only_once()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let category = EntityType::COW.category;
    let chunks = (289 + category.max - 1) / category.max;
    world.refresh_spawn_state(|entities| SpawnState::from_roster(chunks, entities, &world));
    let old = Probe::new(&world, 8.);
    assert!(world.add_entity_silent(old.clone()));
    let set = std::iter::once(Vector2::new(0, 0)).collect();
    let detached = world
        .detach_entities_for_unload(&set)
        .ok_or("unload rejected")?;
    assert_eq!(detached.0.len(), 1);
    world.unregister_entity(old.as_ref());
    world.finish_entity_unload(detached, &set);
    assert!(world.add_entity_silent(Probe::new(&world, 9.)));
    assert!(
        !world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    let current = world.entities.load_full();
    world.unregister_entity(old.as_ref());
    assert!(Arc::ptr_eq(&current, &world.entities.load()));
    assert!(
        !world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn empty_unloads_keep_the_indexed_roster() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    assert!(world.add_entity_silent(Probe::new(&world, 8.)));
    let current = world.entities.load_full();
    let set = std::iter::once(Vector2::new(3, 4)).collect();
    let empty = world
        .detach_entities_for_unload(&set)
        .ok_or("unload rejected")?;
    assert!(empty.0.is_empty());
    world.finish_entity_unload(empty, &set);
    assert!(Arc::ptr_eq(&current, &world.entities.load()));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn spawn_order_republishes_only_when_the_order_changes()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let a = Probe::new(&world, 8.);
    let b = Probe::new(&world, 9.);
    assert!(world.add_entity_silent(a.clone()));
    assert!(world.add_entity_silent(b.clone()));
    let current = world.entities.load_full();
    let inspected = a.lookups.load(Relaxed);
    let area = BoundingBox::new(Vector3::new(6., 62., 6.), Vector3::new(10., 66., 10.));
    for (first, second) in [(&a, &b), (&b, &a)] {
        world
            .tick_spawns
            .lock()
            .unwrap()
            .extend([(1, first.entity.entity_id), (2, second.entity.entity_id)]);
        world.has_tick_spawns.store(true, Relaxed);
        world.order_tick_spawns(|_| true);
        let after = world.entities.load_full();
        assert_eq!(after[0].get_entity().entity_id, first.entity.entity_id);
        assert_eq!(Arc::ptr_eq(&current, &after), Arc::ptr_eq(first, &a));
        let indexed = world.get_entities_at_box(&area);
        assert_eq!(indexed[0].get_entity().entity_id, first.entity.entity_id);
        assert_eq!(a.lookups.load(Relaxed), inspected);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn consecutive_appends_index_only_new_entities_and_preserve_older_queries()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let first = Probe::new(&world, 8.);
    let second = Probe::new(&world, 12.);
    let third = Probe::new(&world, 16.);
    let id = first.entity.entity_id;
    assert!(world.add_entity_silent(first.clone()));
    let old = world.entities.load_full();
    let area = first.entity.bounding_box.load();
    let mut old_query = world.entity_index.query_registered(&world.entities, area);
    assert!(world.entity_index.by_id(&world.entities, id).is_some());
    let inspected = first.lookups.load(Relaxed);

    assert!(world.add_entity_silent(second.clone()));
    assert!(world.add_entity_silent(third.clone()));
    first.entity.set_pos(Vector3::new(-8., 64., 8.));
    third.entity.bounding_box.store(BoundingBox::new(
        Vector3::new(-12., 63., 6.),
        Vector3::new(-7., 66., 9.),
    ));
    let ids = || {
        world
            .get_entities_at_box(&first.entity.bounding_box.load())
            .iter()
            .map(|entry| entry.get_entity().entity_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(), [id, third.entity.entity_id]);
    assert_eq!(first.lookups.load(Relaxed), inspected);
    assert_eq!(old.len(), 1);
    assert_eq!(old_query.next().unwrap().get_entity().entity_id, id);
    assert!(old_query.next().is_none());
    assert!(
        world
            .entity_index
            .by_id(&world.entities, second.entity.entity_id)
            .is_some()
    );
    assert_eq!(ids(), [id, third.entity.entity_id]);

    // A replacement roster can look like an append if only the length is checked.
    world
        .entities
        .store(Arc::new(vec![third.clone(), second.clone(), first.clone()]));
    assert_eq!(ids(), [third.entity.entity_id, id]);
    world.entities.store(Arc::new(vec![
        first.clone(),
        second,
        third.clone(),
        Probe::new(&world, 25.),
    ]));
    assert_eq!(ids(), [id, third.entity.entity_id]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_recount_merges_arrivals_and_departures_without_repeating_mob_callbacks()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let leaving = Probe::new(&world, 8.);
    let arriving = Probe::new(&world, 9.);
    assert!(world.add_entity_silent(leaving.clone()));
    let category = EntityType::COW.category;
    let chunks = (289 + category.max - 1) / category.max;
    let queries = AtomicUsize::new(0);
    world.refresh_spawn_state(|entities| {
        let snapshot = SpawnState::from_roster(chunks, entities, &world);
        if !leaving.entity.is_removed() {
            world.remove_entity(leaving.as_ref());
            assert!(world.add_entity_silent(arriving.clone()));
            queries.store(arriving.lookups.load(Relaxed), Relaxed);
        }
        snapshot
    });
    assert_eq!(arriving.lookups.load(Relaxed), queries.load(Relaxed));
    assert!(
        !world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    world.remove_entity(arriving.as_ref());
    assert!(
        world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn repeating_a_non_saving_spawn_creates_no_second_tracker_or_mob_count()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let category = EntityType::COW.category;
    let chunks = (289 + category.max - 1) / category.max;
    world.refresh_spawn_state(|entities| SpawnState::from_roster(chunks, entities, &world));
    let probe = Probe::new(&world, 8.);
    let tracker = || {
        world
            .entity_tracker
            .get_tracked_entity(probe.entity.entity_id)
            .ok_or("missing tracker")
    };
    world.spawn_entity_non_save(probe.clone());
    let original = tracker()?;
    world.spawn_entity_non_save(probe.clone());
    assert!(Arc::ptr_eq(&original, &tracker()?));
    assert_eq!(world.entities.load().len(), 1);
    assert!(
        !world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    world.remove_entity(probe.as_ref());
    assert!(
        world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delayed_removal_leaves_a_replacement_with_the_same_id_and_uuid_registered()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let original = Probe::new(&world, 8.);
    let id = original.entity.entity_id;
    assert!(world.add_entity_silent(original.clone()));
    world.remove_entity(original.as_ref());
    let replacement: Arc<dyn EntityBase> = Arc::new(Entity::from_uuid_with_id(
        id,
        original.entity.entity_uuid,
        world.clone(),
        original.entity.pos.load(),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(replacement.clone()));
    world.remove_entity(original.as_ref());
    world
        .entity_tracker
        .remove_entity(original.as_ref(), &world);
    world.unregister_entity(original.as_ref());
    assert!(!replacement.get_entity().is_removed());
    assert!(
        world
            .get_entity_by_id(id)
            .is_some_and(|entity| Arc::ptr_eq(&entity, &replacement))
    );
    assert!(world.entity_tracker.has_entity_with_id(id));

    // One stale entry must prevent removal of the entire group.
    let other = Probe::new(&world, 10.);
    assert!(world.add_entity_silent(other.clone()));
    assert!(!world.entities.remove(
        [&other.entity, &original.entity].into_iter(),
        &world.entity_index
    ));
    assert!(world.get_entity_by_id(other.entity.entity_id).is_some());
    assert!(world.get_entity_by_id(id).is_some());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn mob_counts_follow_an_entity_across_moves_and_id_reuse()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let category = EntityType::COW.category;
    let mut state = SpawnState::empty();
    state.set_spawnable_chunk_count((289 + category.max - 1) / category.max);
    let first = Entity::new(world.clone(), Vector3::new(8., 64., 8.), &EntityType::COW);
    state.add_entity(&world, &first);
    let moved = Box::new(first);
    let second = Entity::from_uuid_with_id(
        moved.entity_id,
        moved.entity_uuid,
        world.clone(),
        moved.pos.load(),
        &EntityType::COW,
    );
    state.add_entity(&world, &second);
    state.remove_entity(&world, moved.as_ref());
    state.remove_entity(&world, moved.as_ref());
    assert!(!state.can_spawn_for_category_global(category));
    state.remove_entity(&world, &second);
    assert!(state.can_spawn_for_category_global(category));
    world.level.shutdown().await;
    Ok(())
}
