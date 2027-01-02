use std::sync::Arc;

use arc_swap::ArcSwap;
use pumpkin_data::entity::EntityType;
use pumpkin_util::{GameMode, math::vector3::Vector3};
use pumpkin_world::region::RegionMember;

use crate::{
    entity::{
        Entity, EntityBase, ai::test_support::world, passive::cow::CowEntity, player::Player,
    },
    net::{ClientPlatform, GameProfile, PlayerConfig},
    plugin::api::events::player::player_teleport::TeleportCause,
};

#[tokio::test]
async fn entity_region_membership_follows_spawn_movement_and_removal()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.0, 64.0, 0.0),
        &EntityType::COW,
    ));
    let member = RegionMember::Entity(cow.get_entity().entity_id);
    world.add_entity_silent(cow.clone());
    world.add_entity_silent(cow.clone());
    world.level.maintain_regions().await?;
    let original = world
        .regions()
        .region_for_member(member)
        .ok_or("Entity has no region")?;
    assert_eq!(
        world.regions().snapshots()[0].entities,
        [cow.get_entity().entity_id]
    );
    cow.get_entity().set_pos(Vector3::new(4096.0, 64.0, 0.0));
    assert!(world.regions().region_for_member(member).is_none());
    world.level.maintain_regions().await?;
    assert!(!world.regions().is_current(original));
    assert!(world.regions().region_for_member(member).is_some());
    world.remove_entity(cow.as_ref());
    cow.get_entity().set_pos(Vector3::new(-4096.0, 64.0, 0.0));
    world.level.maintain_regions().await?;
    assert!(world.regions().region_for_member(member).is_none());
    assert!(world.regions().snapshots().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_region_membership_follows_world_registration_and_movement()
-> Result<(), Box<dyn std::error::Error>> {
    let server_folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&server_folder).await?;
    let source = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let destination = server.create_world(
        "destination".to_owned(),
        pumpkin_data::dimension::Dimension::OVERWORLD,
    );
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::simulated_player(false)),
        GameProfile {
            id: uuid::Uuid::new_v4(),
            name: "RegionPlayer".into(),
            properties: ArcSwap::from_pointee(Vec::new()),
            profile_actions: None,
        },
        PlayerConfig::default(),
        &source,
        GameMode::Survival,
    ));
    let member = RegionMember::Player(player.entity_id());
    source.add_player(&player)?;
    source.level.maintain_regions().await?;
    let original = source
        .regions()
        .region_for_member(member)
        .ok_or("Player has no region")?;
    let owner = source.regions().owner(original)?;
    let held = owner.begin(original).await?;
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = ran.clone();
    let mut batch = std::pin::pin!(
        source.run_player_batches(vec![player.clone()], move |_, _| {
            observed.store(true, std::sync::atomic::Ordering::Relaxed);
        })
    );
    assert!(futures::poll!(&mut batch).is_pending());
    player
        .get_entity()
        .set_pos(Vector3::new(-4096.0, 64.0, 0.0));
    drop(held);
    batch.await?;
    assert!(!ran.load(std::sync::atomic::Ordering::Relaxed));
    source.level.maintain_regions().await?;
    assert!(!source.regions().is_current(original));
    source
        .remove_player(&player, false)
        .await
        .ok_or("Player was not removed")?;
    destination.insert_player(&player);
    player.get_entity().set_world(destination.clone());
    player.get_entity().set_pos(Vector3::new(4096.0, 64.0, 0.0));
    let observed = ran.clone();
    source
        .run_player_batches(vec![player.clone()], move |_, _| {
            observed.store(true, std::sync::atomic::Ordering::Relaxed);
        })
        .await?;
    assert!(!ran.load(std::sync::atomic::Ordering::Relaxed));
    source.level.maintain_regions().await?;
    destination.level.maintain_regions().await?;
    assert!(source.regions().region_for_member(member).is_none());
    assert!(source.regions().snapshots().is_empty());
    assert!(destination.regions().region_for_member(member).is_some());
    assert_eq!(
        destination.regions().snapshots()[0].players,
        [player.entity_id()]
    );
    destination.remove_player(&player, false).await;
    destination.level.maintain_regions().await?;
    assert!(destination.regions().snapshots().is_empty());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn region_access_changes_loaded_blocks_and_rejects_other_owners()
-> Result<(), Box<dyn std::error::Error>> {
    use super::region::RegionAccessError;
    use pumpkin_data::Block;
    use pumpkin_scheduler::RegionContext;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    for x in [0, 128] {
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(x, 0), ChunkData::empty_sync(x, 0));
    }
    world
        .level
        .maintain_regions_for([Vector2::new(0, 0), Vector2::new(128, 0)])
        .await?;
    let position = BlockPos::new(0, 64, 0);
    let route = world
        .regions()
        .region_at(Vector2::new(0, 0))
        .ok_or("Region is absent")?;
    let stone = Block::STONE.default_state.id;
    world
        .handle()
        .run_at(position, move |region| {
            assert_eq!(
                RegionContext::current().map(|context| context.route()),
                Some(route)
            );
            assert_eq!(
                region.block_state(position)?,
                Some(Block::AIR.default_state.id)
            );
            assert_eq!(
                region.set_block_state(position, stone, BlockFlags::NOTIFY_LISTENERS)?,
                Some(Block::AIR.default_state.id)
            );
            assert_eq!(region.block_state(position)?, Some(stone));
            assert!(matches!(
                region.block_state(BlockPos::new(2048, 64, 0)),
                Err(RegionAccessError::OutsideRegion)
            ));
            Ok(())
        })
        .await?;
    assert_eq!(world.get_block_state_id(&position), stone);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn dimension_transfer_removes_the_source_region_member()
-> Result<(), Box<dyn std::error::Error>> {
    let source_folder = tempfile::tempdir()?;
    let destination_folder = tempfile::tempdir()?;
    let source = world(&source_folder);
    let destination = world(&destination_folder);
    let cow = CowEntity::new(Entity::new(
        source.clone(),
        Vector3::new(0.0, 64.0, 0.0),
        &EntityType::COW,
    ));
    let member = cow.get_entity().region_member();
    assert!(source.add_entity_silent(cow.clone()));
    source.level.maintain_regions().await?;
    let cross = || {
        cow.get_entity().teleport_and_return(
            Vector3::new(4096.0, 64.0, 0.0),
            None,
            None,
            &destination,
            TeleportCause::Unknown,
        )
    };
    let saving = destination.dimension_data_save_lock.lock().await;
    let mut unload = Box::pin(destination.save_for_unload());
    assert!(futures::poll!(&mut unload).is_pending());
    assert!(cross().is_none());
    assert!(!cow.get_entity().is_removed());
    assert!(
        source
            .get_entity_by_id(cow.get_entity().entity_id)
            .is_some()
    );
    drop(unload);
    drop(saving);
    let Some(crate::entity::Teleported::ToWorld(transferred)) = cross() else {
        return Err("Entity was not transferred".into());
    };
    source.level.maintain_regions().await?;
    destination.level.maintain_regions().await?;
    assert!(source.regions().region_for_member(member).is_none());
    assert!(source.regions().snapshots().is_empty());
    assert!(
        destination
            .regions()
            .region_for_member(transferred.get_entity().region_member())
            .is_some()
    );
    source.level.shutdown().await;
    destination.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_interactions_recheck_their_regions_after_admission()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_scheduler::RegionContext;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    for x in [0, 256] {
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(x, 0), ChunkData::empty_sync(x, 0));
    }
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::simulated_player(false)),
        GameProfile {
            id: uuid::Uuid::new_v4(),
            name: "RegionPlayer".into(),
            properties: ArcSwap::from_pointee(Vec::new()),
            profile_actions: None,
        },
        PlayerConfig::default(),
        &world,
        GameMode::Survival,
    ));
    player.get_entity().set_pos(Vector3::new(0.0, 64.0, 0.0));
    world.add_player(&player)?;
    world
        .run_player_interactions(vec![player.clone()], |_, _| {
            panic!("A joining player cannot pick up items before their region is published");
        })
        .await?;

    world
        .level
        .maintain_regions_for([Vector2::new(0, 0), Vector2::new(256, 0)])
        .await?;
    let route = world
        .regions()
        .published_region_for_member(player.get_entity().region_member())
        .ok_or("Missing player owner")?;
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut batch = std::pin::pin!(world.run_player_interactions(
        vec![player.clone()],
        move |world, player| {
            let target = world
                .regions()
                .region_at(player.get_entity().chunk_pos.load())
                .expect("Missing destination owner");
            assert!(
                RegionContext::current()
                    .expect("Missing owner context")
                    .contains_route(target)
            );
            observed.fetch_add(1, Ordering::Relaxed);
        }
    ));
    assert!(futures::poll!(&mut batch).is_pending());
    player.get_entity().set_pos(Vector3::new(4096.0, 64.0, 0.0));
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(5), batch).await??;
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn queued_transfer_runs_once_after_the_destination_merges()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8., 64., 8.),
        &EntityType::COW,
    ));
    world.add_entity_silent(cow.clone());
    let target = BlockPos::new(1032, 64, 8);
    let pos = target.chunk_position();
    world
        .level
        .loaded_chunks
        .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
    world.level.maintain_regions_for([pos]).await?;
    let old = world
        .regions()
        .region_at(pos)
        .ok_or("Missing destination")?;
    let held = world.regions().owner(old)?.begin(old).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut transfer = std::pin::pin!(world.run_entity_transition(
        cow,
        world.clone(),
        target,
        Vec::new(),
        move |world, _| {
            let owner = world.regions().region_at(pos).unwrap();
            assert!(
                pumpkin_scheduler::RegionContext::current()
                    .unwrap()
                    .contains_route(owner)
            );
            observed.fetch_add(1, Ordering::Relaxed);
        }
    ));
    assert!(futures::poll!(&mut transfer).is_pending());
    let bridge = Vector2::new(32, 0);
    world
        .level
        .loaded_chunks
        .insert(bridge, ChunkData::empty_sync(bridge.x, bridge.y));
    world.level.maintain_regions_for([bridge]).await?;
    drop(held);
    assert!(!world.regions().is_current(old));
    tokio::time::timeout(std::time::Duration::from_secs(5), transfer).await??;
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn plugin_teleport_prepares_an_unpublished_destination()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    use crate::{
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::{EventPriority, entity::entity_teleport::EntityTeleportEvent},
        },
        server::Server,
    };
    #[derive(Default)]
    struct Pause {
        entered: tokio::sync::Notify,
        resume: tokio::sync::Notify,
    }
    impl EventRwHandler<EntityTeleportEvent> for Pause {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut EntityTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.entered.notify_one();
                self.resume.notified().await;
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8., 64., 8.),
        &EntityType::COW,
    ));
    world.add_entity_silent(cow.clone());
    world.level.maintain_regions().await?;
    let pos = Vector2::new(256, 0);
    world
        .level
        .loaded_chunks
        .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
    assert!(world.regions().region_at(pos).is_none());

    let pause = Arc::new(Pause::default());
    server
        .plugin_manager
        .register_blocking(pause.clone(), EventPriority::Normal, None);
    let target = Vector3::new(4104., 64., 8.);
    let route = world
        .regions()
        .published_region_for_member(cow.get_entity().region_member())
        .ok_or("Missing cow region")?;
    world
        .regions()
        .owner(route)?
        .run(route, |_| async {
            world
                .request_plugin_teleport(cow.clone(), target, None, None)
                .unwrap();
            assert_ne!(cow.get_entity().pos.load(), target);
            Ok(())
        })
        .await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.entered.notified()).await?;
    let shutting_down =
        tokio::time::timeout(std::time::Duration::from_secs(1), world.shutdown()).await;
    pause.resume.notify_one();
    assert!(matches!(shutting_down,Ok(Err(error)) if error.contains("transfer")));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while cow.get_entity().pos.load() != target {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(world.regions().region_at(pos).is_some());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_plugin_teleport_checks_the_region_before_waking_a_player()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        entity::ai::test_support::{java_sound_recipient, regional_server},
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::EventPriority,
            player::player_teleport::{PlayerTeleportEvent, TeleportCause},
        },
        server::Server,
    };
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    struct RedirectTwice(AtomicUsize);

    impl EventRwHandler<PlayerTeleportEvent> for RedirectTwice {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerTeleportEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.fetch_add(1, Relaxed) < 2 {
                    event.to = Vector3::new(4104., 64., 8.);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Sleeper")?;
    player.sleep(BlockPos::new(1, 64, 1));
    let initial = player.position();
    load_player_regions(&world, &[Vector2::new(0, 0), Vector2::new(256, 0)]).await?;
    server.plugin_manager.register_blocking(
        Arc::new(RedirectTwice(AtomicUsize::new(0))),
        EventPriority::Normal,
        None,
    );
    let route = world
        .regions()
        .published_region_for_member(player.get_entity().region_member())
        .ok_or("Missing player region")?;
    world
        .regions()
        .owner(route)?
        .run(route, |_| async {
            let local = Vector3::new(8., 64., 8.);
            let teleport = || world.request_plugin_teleport(player.clone(), local, None, None);
            teleport().unwrap();
            assert!(player.is_sleeping());
            assert_eq!(player.position(), initial);

            let id = player.teleport_id_count.load(Relaxed);
            assert!(!player.request_teleport_to(local, None, None, TeleportCause::Spectate));
            assert_eq!(player.position(), initial);
            assert_eq!(player.teleport_id_count.load(Relaxed), id);

            teleport().unwrap();
            assert!(!player.is_sleeping());
            assert_eq!(player.position(), local);
            Ok(())
        })
        .await?;
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_queued_rider_keeps_the_destination_until_its_task_starts()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;

    let folder = tempfile::tempdir()?;
    let server = test_support::regional_server(&folder).await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let destination = server.create_world("arrival".into(), Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &source, "Rider")?;
    let position = Vector3::new(8.0, 64.0, 8.0);
    let revision = player.get_entity().teleport_revision();
    let mut unload = Box::pin(destination.save_for_unload());
    assert!(futures::poll!(&mut unload).is_pending());
    assert!(
        player
            .teleport_with_cause(
                position,
                None,
                None,
                destination.clone(),
                TeleportCause::Unknown
            )
            .is_none()
    );
    assert_eq!(player.get_entity().teleport_revision(), revision);
    drop(unload);

    player.schedule_world_teleport(
        super::portal::TeleportTransition::absolute(destination, position, None, None),
        TeleportCause::Unknown,
        Some(42),
        None,
        revision,
    );
    // The current-thread executor has not polled the rider's task yet.
    let mut unload = std::pin::pin!(server.unload_world("arrival"));
    assert!(matches!(
        futures::poll!(&mut unload),
        std::task::Poll::Ready(Err(message)) if message.contains("during a transfer")
    ));
    player.get_entity().invalidate_pending_teleports();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_world_change_waits_for_destination_ownership()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let destination = server.create_world("target".into(), Dimension::OVERWORLD);
    let pos = Vector2::new(128, 0);
    destination
        .level
        .loaded_chunks
        .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::simulated_player(false)),
        GameProfile {
            id: uuid::Uuid::new_v4(),
            name: "RegionPlayer".into(),
            properties: ArcSwap::from_pointee(Vec::new()),
            profile_actions: None,
        },
        PlayerConfig::default(),
        &source,
        GameMode::Survival,
    ));
    player.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
    source.add_player(&player)?;
    source.level.maintain_regions().await?;
    destination.level.maintain_regions_for([pos]).await?;
    let route = destination
        .regions()
        .region_at(pos)
        .ok_or("Missing destination owner")?;
    let owner = destination.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let stale = super::entity_tracker::TrackingBatch {
        partial: false,
        players: vec![player.clone()],
        entities: source
            .entity_tracker
            .get_tracked_entity(player.entity_id())
            .into_iter()
            .collect(),
    };
    let mut transfer = std::pin::pin!(player.teleport_world(
        destination.clone(),
        Vector3::new(2056.0, 64.0, 8.0),
        None,
        None
    ));
    assert!(futures::poll!(&mut transfer).is_pending());
    assert!(Arc::ptr_eq(&player.world(), &source));
    assert!(source.get_player_by_uuid(player.gameprofile.id).is_some());
    assert!(
        destination
            .get_player_by_uuid(player.gameprofile.id)
            .is_none()
    );
    let mut unload = std::pin::pin!(server.unload_world("target"));
    assert!(matches!(
        futures::poll!(&mut unload),
        std::task::Poll::Ready(Err(message)) if message.contains("during a transfer")
    ));
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(10), transfer).await?;
    assert!(Arc::ptr_eq(&player.world(), &destination));
    assert!(source.get_player_by_uuid(player.gameprofile.id).is_none());
    assert!(
        destination
            .get_player_by_uuid(player.gameprofile.id)
            .is_some()
    );
    let dirty = &player.get_entity().velocity_dirty;
    dirty.store(true, std::sync::atomic::Ordering::Relaxed);
    source
        .run_shared_gameplay(move |world| {
            super::entity_tracker::TrackingBatch::apply(&world, vec![stale]);
        })
        .await?;
    assert!(dirty.load(std::sync::atomic::Ordering::Relaxed));
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opposite_world_changes_release_the_source_before_waiting()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        entity::ai::test_support::{java_sound_recipient, regional_server},
        plugin::{
            BoxFuture, EventRwHandler, api::events::EventPriority,
            player::player_change_world::PlayerChangeWorldEvent,
        },
        server::Server,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    // Hold each player at the last event that can redirect the transfer.
    // Both source regions are busy when the first transfer tries to move.
    struct Crossings(tokio::sync::Barrier);
    impl EventRwHandler<PlayerChangeWorldEvent> for Crossings {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerChangeWorldEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.wait().await;
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let a = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let b = server.create_world("target".into(), Dimension::OVERWORLD);
    let (first, _peer) = java_sound_recipient(&server, &a, "First")?;
    let (second, _other) = java_sound_recipient(&server, &b, "Second")?;
    let start = Vector3::new(8., 64., 8.);
    let end = Vector3::new(2056., 64., 8.);
    for (world, player, position) in [(&a, &first, start), (&b, &second, end)] {
        player.get_entity().set_pos(position);
        let pos = Vector2::new((position.x as i32) >> 4, 0);
        world
            .level
            .loaded_chunks
            .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        world.level.maintain_regions_for([pos]).await?;
    }
    server.plugin_manager.register_blocking(
        Arc::new(Crossings(tokio::sync::Barrier::new(2))),
        EventPriority::Normal,
        None,
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            first.teleport_world(b.clone(), end, None, None),
            second.teleport_world(a.clone(), start, None, None)
        );
    })
    .await?;
    assert!(Arc::ptr_eq(&first.world(), &b));
    assert!(Arc::ptr_eq(&second.world(), &a));
    assert_eq!(first.get_entity().pos.load(), end);
    assert_eq!(second.get_entity().pos.load(), start);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_chunk_completion_retries_after_region_merge()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_scheduler::RegionContext;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    for x in [0, 64, 192] {
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(x, 0), ChunkData::empty_sync(x, 0));
    }
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::simulated_player(false)),
        GameProfile {
            id: uuid::Uuid::new_v4(),
            name: "ChunkCompletion".into(),
            properties: ArcSwap::from_pointee(Vec::new()),
            profile_actions: None,
        },
        PlayerConfig::default(),
        &world,
        GameMode::Survival,
    ));
    player.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
    world.add_player(&player)?;
    world
        .level
        .maintain_regions_for([
            Vector2::new(0, 0),
            Vector2::new(64, 0),
            Vector2::new(192, 0),
        ])
        .await?;
    let route = world
        .regions()
        .region_at(Vector2::new(0, 0))
        .ok_or("Missing player region")?;
    let missing = Vector2::new(256, 0);
    let skipped = world
        .run_player_chunk_job(
            player.clone(),
            super::region::PlayerChunks::Watched(missing),
            |_, _| (),
        )
        .await?;
    assert_eq!(skipped, None);
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let mut completion = std::pin::pin!(world.run_player_chunk_job(
        player.clone(),
        super::region::PlayerChunks::Delivery(vec![Vector2::new(0, 0), Vector2::new(192, 0)]),
        |world, player| {
            let route = world
                .regions()
                .published_region_for_member(player.get_entity().region_member())
                .expect("Missing current region");
            assert!(
                RegionContext::current()
                    .expect("Missing region context")
                    .contains_route(route)
            );
            player.entity_id()
        },
    ));
    assert!(futures::poll!(&mut completion).is_pending());
    world.level.loaded_chunks.remove(&Vector2::new(192, 0));
    world
        .level
        .maintain_regions_for([Vector2::new(192, 0)])
        .await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(32, 0), ChunkData::empty_sync(32, 0));
    world
        .level
        .maintain_regions_for([Vector2::new(32, 0)])
        .await?;
    drop(held);
    let completed = tokio::time::timeout(std::time::Duration::from_secs(5), completion).await?;
    assert_eq!(completed?, Some(player.entity_id()));
    assert!(!world.regions().is_current(route));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_chunk_delivery_keeps_its_result_when_the_region_merges()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, regional_server};
    use pumpkin_util::math::vector2::Vector2;
    use std::time::Duration;

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Delivery")?;
    player.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
    let origin = Vector2::new(0, 0);
    load_player_regions(&world, &[origin, Vector2::new(64, 0)]).await?;

    let limit = Duration::from_secs(5);
    let (started, entered) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let mut delivery = std::pin::pin!(world.run_player_chunk_job(
        player.clone(),
        super::region::PlayerChunks::Delivery(vec![origin]),
        move |_, selected| {
            assert!(started.send(()).is_ok());
            assert!(resume.recv_timeout(limit).is_ok());
            selected.entity_id()
        },
    ));
    assert!(futures::poll!(&mut delivery).is_pending());
    tokio::time::timeout(limit, entered).await??;
    let bridge = [Vector2::new(32, 0)];
    let mut merge = std::pin::pin!(load_player_regions(&world, &bridge));
    assert!(futures::poll!(&mut merge).is_pending());
    release.send(())?;
    tokio::time::timeout(limit, merge).await??;
    assert_eq!(
        tokio::time::timeout(limit, delivery).await??,
        Some(player.entity_id())
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chunk_ticks_finish_ready_regions_before_waiting_for_a_busy_region()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_scheduler::{CpuExecutor, CpuWorkClass, RegionContext};
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let workers = CpuExecutor::shared(CpuWorkClass::Simulation)?.current_num_threads();
    let chunks: Vec<_> = (0..i32::try_from(workers * 4)?)
        .map(|i| Vector2::new(i * 256, 0))
        .collect();
    for &chunk in &chunks {
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    world
        .level
        .maintain_regions_for(chunks.iter().copied())
        .await?;
    let routes = world.regions().routes();
    assert_eq!(routes.len(), chunks.len());
    let held = world.regions().owner(routes[0])?.begin(routes[0]).await?;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let items = (0..3).flat_map(|tick| chunks.iter().map(move |&chunk| (chunk, tick)));
    let ticks = world.run_chunk_tick_batches(
        items,
        |item| item.0,
        move |world, batch| {
            for (chunk, tick) in batch {
                let route = world.regions().region_at(chunk);
                assert_eq!(RegionContext::current().map(|ctx| ctx.route()), route);
                let _ = tx.send((route, tick));
            }
        },
    );
    let observe = async {
        let mut counts = vec![0; routes.len()];
        for _ in 0..3 * (routes.len() - 1) {
            let (route, tick) = rx.recv().await.ok_or("Missing chunk tick")?;
            let index = routes
                .iter()
                .position(|&r| Some(r) == route)
                .ok_or("Unknown region")?;
            assert_ne!(index, 0);
            assert_eq!(tick, counts[index]);
            counts[index] += 1;
        }
        assert!(counts[1..].iter().all(|&count| count == 3));
        drop(held);
        for tick in 0..3 {
            assert_eq!(rx.recv().await, Some((Some(routes[0]), tick)));
        }
        assert!(rx.recv().await.is_none());
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (result, observed) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(ticks, observe)
    })
    .await?;
    result?;
    observed?;
    world.level.shutdown().await;
    Ok(())
}

async fn load_player_regions(
    world: &super::World,
    chunks: &[pumpkin_util::math::vector2::Vector2<i32>],
) -> Result<(), pumpkin_scheduler::SchedulerError> {
    use pumpkin_world::chunk::ChunkData;

    for &chunk in chunks {
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    }
    world
        .level
        .maintain_regions_for(chunks.iter().copied())
        .await
}

#[tokio::test]
async fn region_merges_preserve_results_from_running_tick_groups()
-> Result<(), Box<dyn std::error::Error>> {
    use super::region::RegionAccessError;
    use pumpkin_scheduler::SchedulerError;
    use pumpkin_util::math::vector2::Vector2;
    use std::time::Duration;

    let limit = Duration::from_secs(5);
    for (count, fail) in [(1, false), (2, false), (2, true)] {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        load_player_regions(&world, &[Vector2::new(0, 0), Vector2::new(64, 0)]).await?;
        let mut routes = world.regions().routes();
        assert_eq!(routes.len(), 2);
        routes.truncate(count);
        let owner = world.regions().owner(routes[0])?;
        let (started, mut entered) = tokio::sync::mpsc::unbounded_channel();
        let (release, resume) = crossbeam::channel::bounded(1);
        let items = vec![(routes.clone(), 1), (routes, 2)];
        let mut ticks = std::pin::pin!(world.run_region_groups(items, move |_, _, mut turns| {
            assert_eq!(turns.remove(0), 1);
            assert!(started.send(()).is_ok());
            assert!(resume.recv_timeout(limit).is_ok());
            if fail {
                return Err(SchedulerError::Stopped);
            }
            Ok(turns)
        }));
        assert!(futures::poll!(&mut ticks).is_pending());
        assert_eq!(tokio::time::timeout(limit, entered.recv()).await?, Some(()));

        // Publishing the merged region must wait for the worker to finish.
        let bridge = [Vector2::new(32, 0)];
        let mut merge = std::pin::pin!(load_player_regions(&world, &bridge));
        assert!(futures::poll!(&mut merge).is_pending());
        assert!(!owner.is_active());
        assert!(futures::poll!(&mut ticks).is_pending());
        release.send(())?;
        let result = tokio::time::timeout(limit, ticks).await?;
        if fail {
            assert!(matches!(
                result,
                Err(RegionAccessError::Scheduler(SchedulerError::Stopped))
            ));
        } else {
            assert_eq!(result?, [2]);
        }
        tokio::time::timeout(limit, merge).await??;
        assert_eq!(world.regions().routes().len(), 1);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn player_steps_retry_only_when_the_selected_region_retires()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_scheduler::SchedulerError;
    use pumpkin_util::math::vector2::Vector2;

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    load_player_regions(&world, &[Vector2::new(0, 0), Vector2::new(64, 0)]).await?;
    let route = world.regions().routes()[0];
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let context = held.context();
    let attempt = || world.try_player_step(&context, route, || ());
    assert_eq!(attempt()?, Some(()));
    owner.stop();
    assert!(matches!(attempt(), Err(SchedulerError::Stopped)));
    load_player_regions(&world, &[Vector2::new(32, 0)]).await?;
    assert_eq!(attempt()?, None);
    world.regions().close();
    assert!(matches!(attempt(), Err(SchedulerError::Stopped)));
    drop(held);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn closing_a_world_stops_tick_groups_waiting_for_admission()
-> Result<(), Box<dyn std::error::Error>> {
    use super::region::RegionAccessError;
    use pumpkin_scheduler::SchedulerError;
    use pumpkin_util::math::vector2::Vector2;

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    load_player_regions(&world, &[Vector2::new(0, 0)]).await?;
    let route = world.regions().routes()[0];
    let held = world.regions().owner(route)?.begin(route).await?;
    let mut ticks =
        std::pin::pin!(world.run_region_groups(vec![(vec![route], ())], |_, _, turns| Ok(turns)));
    assert!(futures::poll!(&mut ticks).is_pending());
    world.regions().close();
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(5), ticks).await?,
        Err(RegionAccessError::Scheduler(SchedulerError::Stopped))
    ));
    drop(held);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chunk_updates_sum_region_counts_and_keep_unrouted_updates_together()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::regional_server;
    use pumpkin_util::math::vector2::Vector2;

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let [a, b, c, d] = [0, 1, 256, 257].map(|x| Vector2::new(x, 0));
    load_player_regions(&world, &[a, b, c, d]).await?;
    let total = world
        .run_counted_chunk_updates(
            vec![a, c, b, d, a],
            |pos| *pos,
            move |_, chunks| {
                if chunks == [a, b, a] {
                    7
                } else {
                    assert_eq!(chunks, [c, d]);
                    11
                }
            },
        )
        .await?;
    assert_eq!(total, 18);

    let updates = [a, Vector2::new(128, 0), c];
    let total = world
        .run_counted_chunk_updates(
            updates.to_vec(),
            |pos| *pos,
            move |_, chunks| {
                assert_eq!(chunks, updates);
                9
            },
        )
        .await?;
    assert_eq!(total, 9);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_new_mining_region_retries_only_the_unfinished_player_turn()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, regional_server};
    use pumpkin_scheduler::RegionContext;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::time::Duration;

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (first, _first_peer) = java_sound_recipient(&server, &world, "First")?;
    let (miner, _miner_peer) = java_sound_recipient(&server, &world, "Miner")?;
    let players = vec![first, miner.clone()];
    for player in &players {
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
    }
    load_player_regions(&world, &[Vector2::new(0, 0)]).await?;
    let route = world
        .single_player_region(players.iter())
        .ok_or("Expected one player region")?;
    let held = world.regions().owner(route)?.begin(route).await?;
    let target = BlockPos::new(4104, 64, 8);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let miner_id = miner.entity_id();
    let mut ticks = std::pin::pin!(world.run_player_batches(players, move |world, player| {
        let context = RegionContext::current().expect("Missing player context");
        let other = world
            .regions()
            .region_at(target.chunk_position())
            .expect("Missing target owner");
        assert_eq!(context.route(), route);
        assert_eq!(
            context.contains_route(other),
            player.entity_id() == miner_id
        );
        assert_eq!(
            observed.fetch_add(1, Relaxed),
            usize::from(player.entity_id() == miner_id)
        );
    }));
    assert!(futures::poll!(&mut ticks).is_pending());
    tokio::time::timeout(
        Duration::from_secs(5),
        load_player_regions(&world, &[target.chunk_position()]),
    )
    .await??;
    assert!(world.regions().has_multiple_regions());
    miner.start_delayed_destroy(target);
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), ticks).await??;
    assert_eq!(calls.load(Relaxed), 2);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn waiting_player_tick_follows_a_move_and_locks_the_mining_target()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, regional_server};
    use pumpkin_scheduler::RegionContext;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Miner")?;
    player.get_entity().set_pos(Vector3::new(0.0, 64.0, 0.0));
    let chunks = [
        Vector2::new(0, 0),
        Vector2::new(256, 0),
        Vector2::new(-256, 0),
    ];
    load_player_regions(&world, &chunks).await?;
    let source = world
        .regions()
        .region_at(chunks[0])
        .ok_or("Missing source")?;
    let held = world.regions().owner(source)?.begin(source).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut ticks = std::pin::pin!(world.run_player_batches(
        vec![player.clone()],
        move |world, player| {
            let ctx = RegionContext::current().expect("Missing player context");
            assert_eq!(Some(ctx.route()), world.regions().region_at(chunks[1]));
            assert_eq!(
                Some(ctx.route()),
                world
                    .regions()
                    .published_region_for_member(player.get_entity().region_member())
            );
            assert!(
                ctx.contains_route(
                    world
                        .regions()
                        .region_at(chunks[2])
                        .expect("Missing target")
                )
            );
            assert!(!ctx.contains_route(source));
            observed.fetch_add(1, Relaxed);
        }
    ));
    assert!(futures::poll!(&mut ticks).is_pending());
    player.get_entity().set_pos(Vector3::new(4096.0, 64.0, 0.0));
    player.start_delayed_destroy(BlockPos::new(-4096, 64, 0));
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(5), ticks).await??;
    assert_eq!(calls.load(Relaxed), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_packet_turn_runs_for_block_acknowledgements_resyncs_and_input()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, regional_server};
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{MultiVersionJavaPacket, RawPacket, java::server::play::SPlayerLoaded};
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use std::sync::atomic::Ordering::Relaxed;

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Miner")?;
    let client = player.client.java().ok_or("Expected Java client")?;
    player.get_entity().set_pos(Vector3::new(0.0, 64.0, 0.0));
    load_player_regions(&world, &[Vector2::new(0, 0)]).await?;
    assert!(!player.needs_packet_processing());

    player
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            Vector2::new(0, 0),
            super::chunks::chunker::get_view_distance(&player),
        ));
    client.packet_sequence.store(0, Relaxed);
    assert!(player.needs_packet_processing());
    let route = world
        .regions()
        .region_at(Vector2::new(0, 0))
        .ok_or("missing region")?;
    let held = world.regions().owner(route)?.begin(route).await?;
    world.register_block_change(
        BlockPos::new(0, 64, 0),
        pumpkin_data::Block::STONE.default_state.id,
    );
    world.flush_tick_blocks().await?;
    drop(held);
    world.process_player_packets(&server).await?;
    assert_eq!(client.packet_sequence.load(Relaxed), 0);
    world.flush_tick_blocks().await?;
    // A later change in another visible chunk must not delay the first ACK.
    world.register_block_change(
        BlockPos::new(16, 64, 0),
        pumpkin_data::Block::STONE.default_state.id,
    );
    world.process_player_packets(&server).await?;
    assert_eq!(client.packet_sequence.load(Relaxed), -1);
    assert!(!player.needs_packet_processing());

    client
        .pending_block_entity_resync
        .lock()
        .unwrap()
        .push(BlockPos::new(0, 64, 0));
    assert!(player.needs_packet_processing());
    world.process_player_packets(&server).await?;
    assert!(
        client
            .pending_block_entity_resync
            .lock()
            .unwrap()
            .is_empty()
    );
    assert!(!player.needs_packet_processing());

    player.set_client_loaded(false);
    player.inbound_packets.push(RawPacket {
        id: SPlayerLoaded::to_id(CURRENT_MC_VERSION),
        payload: bytes::Bytes::new(),
    });
    assert!(player.needs_packet_processing());
    world.process_player_packets(&server).await?;
    assert!(player.has_client_loaded());
    assert!(!player.needs_packet_processing());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn players_in_end_credits_receive_packets_until_disconnect()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, regional_server};
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{MultiVersionJavaPacket, RawPacket, java::server::play::SPlayerLoaded};
    use pumpkin_world::region::DeferredRegions;

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Explorer")?;
    let member = player.get_entity().region_member();
    load_player_regions(&world, &[player.get_entity().chunk_pos.load()]).await?;
    let roster = vec![player.clone()];
    assert!(
        world
            .regions()
            .published_region_for_member(member)
            .is_some()
    );
    assert!(world.take_player_out_for_credits(&player));
    assert!(
        world
            .ticking_players(&DeferredRegions::default())
            .is_empty()
    );

    world
        .run_player_interactions(roster, |_, _| {
            panic!("a player in the credits still received a collision or pickup");
        })
        .await?;
    player.set_client_loaded(false);
    player.inbound_packets.push(RawPacket {
        id: SPlayerLoaded::to_id(CURRENT_MC_VERSION),
        payload: bytes::Bytes::new(),
    });
    world.process_player_packets(&server).await?;
    assert!(player.has_client_loaded());
    assert!(world.remove_player(&player, false).await.is_some());
    world.maintain_regions().await?;
    assert!(world.regions().region_for_member(member).is_none());
    server.shutdown().await;
    Ok(())
}

tokio::task_local! {
    pub(super) static PACKET_RETRY_ROUTE: tokio::sync::mpsc::UnboundedSender<pumpkin_scheduler::RegionRoute>;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewritten_move_changes_the_next_packet_owner_without_resetting_the_limit()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        entity::ai::test_support::{java_sound_recipient, regional_server},
        plugin::{
            BoxFuture, EventRwHandler, api::events::EventPriority,
            server::packet::PacketReceivedEvent,
        },
        server::Server,
    };
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, MultiVersionJavaPacket, RawPacket, java::server::play::SPlayerPosition,
    };
    use pumpkin_scheduler::{RegionContext, RegionRoute};
    use pumpkin_util::math::vector2::Vector2;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Input {
        seen: Mutex<Vec<RegionRoute>>,
    }

    impl EventRwHandler<PacketReceivedEvent> for Input {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketReceivedEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let route = RegionContext::current()
                    .expect("Missing input region")
                    .route();
                let mut seen = self.seen.lock().unwrap();
                seen.push(route);
                if seen.len() == 1 {
                    let mut data = Vec::new();
                    SPlayerPosition {
                        position: Vector3::new(4096.0, 64.0, 0.0),
                        collision: 0,
                    }
                    .write_packet_data(&mut data, &CURRENT_MC_VERSION)
                    .unwrap();
                    event.packet_id = SPlayerPosition::to_id(CURRENT_MC_VERSION);
                    event.payload = data.into();
                } else {
                    event.cancelled = true;
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Moving")?;
    player.get_entity().set_pos(Vector3::new(0.0, 64.0, 0.0));
    player.set_client_loaded(true);
    let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
    load_player_regions(&world, &chunks).await?;
    let source = world
        .regions()
        .region_at(chunks[0])
        .ok_or("Missing source")?;
    let target = world
        .regions()
        .region_at(chunks[1])
        .ok_or("Missing destination")?;
    let held = world.regions().owner(target)?.begin(target).await?;
    let input = Arc::new(Input::default());
    server
        .plugin_manager
        .register_blocking(input.clone(), EventPriority::Normal, None);
    for _ in 0..=Player::MAX_PACKETS_PER_TICK {
        player.inbound_packets.push(RawPacket {
            id: -1,
            payload: bytes::Bytes::new(),
        });
    }
    let (retry, mut waiting) = tokio::sync::mpsc::unbounded_channel();
    let mut packets =
        std::pin::pin!(PACKET_RETRY_ROUTE.scope(retry, world.process_player_packets(&server)));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            result = &mut packets => panic!("Packet processing finished while the destination was busy: {result:?}"),
            route = waiting.recv() => assert_eq!(route, Some(target)),
        }
    }).await?;
    assert_eq!(input.seen.lock().unwrap().as_slice(), &[source]);
    assert_eq!(player.get_entity().chunk_pos.load(), chunks[0]);
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(5), packets).await??;
    assert_eq!(player.get_entity().chunk_pos.load(), chunks[1]);
    assert_eq!(player.inbound_packets.len(), 1);
    let seen = input.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), Player::MAX_PACKETS_PER_TICK);
    assert!(seen[1..].iter().all(|&route| route == target));
    server.shutdown().await;
    Ok(())
}

fn attack_packet(
    target: i32,
    interact: bool,
) -> Result<pumpkin_protocol::RawPacket, Box<dyn std::error::Error>> {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, MultiVersionJavaPacket, RawPacket,
        codec::var_int::VarInt,
        java::server::play::{SAttack, SInteract},
    };
    let mut data = Vec::new();
    let entity_id = VarInt(target);
    let id = if interact {
        SInteract {
            entity_id,
            r#type: VarInt(2),
            target_position: Some(Vector3::default()),
            hand: Some(VarInt(0)),
            sneaking: false,
        }
        .write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
        SInteract::to_id(CURRENT_MC_VERSION)
    } else {
        SAttack { entity_id }.write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
        SAttack::to_id(CURRENT_MC_VERSION)
    };
    Ok(RawPacket {
        id,
        payload: data.into(),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_attack_waits_for_the_target_without_repeating_the_event()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        entity::ai::test_support::{java_sound_recipient, regional_server},
        plugin::{
            BoxFuture, EventRwHandler, api::events::EventPriority,
            player::player_interact_entity_event::PlayerInteractEntityEvent,
        },
        server::Server,
    };
    use pumpkin_util::math::vector2::Vector2;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Redirect {
        target: Arc<dyn EntityBase>,
        calls: AtomicUsize,
    }
    impl EventRwHandler<PlayerInteractEntityEvent> for Redirect {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerInteractEntityEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::Relaxed);
                event.target = self.target.clone();
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Attacker")?;
    player.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
    player.set_client_loaded(true);
    let cow = |x| {
        CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0, 8.0),
            &EntityType::COW,
        ))
    };
    let near = cow(9.);
    let far = cow(4104.);
    assert!(world.add_entity_silent(near.clone()));
    assert!(world.add_entity_silent(far.clone()));
    let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
    load_player_regions(&world, &chunks).await?;
    let target = world
        .regions()
        .region_at(chunks[1])
        .ok_or("Missing target")?;
    let redirect = Arc::new(Redirect {
        target: far.clone(),
        calls: AtomicUsize::new(0),
    });
    server
        .plugin_manager
        .register_blocking(redirect.clone(), EventPriority::Normal, None);
    let health = || far.get_living_entity().unwrap().health.load();
    for (attempt, spectator) in [(1, true), (2, false), (3, false)] {
        far.get_entity().set_pos(Vector3::new(4104.0, 64.0, 8.0));
        world.level.maintain_regions().await?;
        player.gamemode.store(GameMode::Survival);
        let held = world.regions().owner(target)?.begin(target).await?;
        let before = health();
        player
            .inbound_packets
            .push(attack_packet(near.get_entity().entity_id, attempt == 3)?);
        let (retry, mut waiting) = tokio::sync::mpsc::unbounded_channel();
        let mut packets =
            std::pin::pin!(PACKET_RETRY_ROUTE.scope(retry, world.process_player_packets(&server)));
        let limit = std::time::Duration::from_secs(5);
        tokio::select! {
            result = &mut packets => panic!("Attack finished while the target was busy: {result:?}"),
            route = tokio::time::timeout(limit, waiting.recv()) => assert_eq!(route?, Some(target)),
        }
        assert_eq!(health(), before);
        // The old region still owns the cow when it comes within reach.
        far.get_entity().set_pos(Vector3::new(10.0, 64.0, 8.0));
        if spectator {
            player.gamemode.store(GameMode::Spectator);
        }
        if attempt == 3 {
            world.remove_entity(far.as_ref());
        }
        drop(held);
        tokio::time::timeout(limit, packets).await??;
        assert_eq!(redirect.calls.load(Ordering::Relaxed), attempt);
        if spectator || attempt == 3 {
            assert_eq!(health(), before);
        } else {
            assert!(health() < before);
        }
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_ticks_retry_after_a_merge_and_skip_disconnected_players()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, regional_server};
    use pumpkin_scheduler::RegionContext;
    use pumpkin_util::math::vector2::Vector2;
    use std::sync::Mutex;

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Waiting")?;
    let (leaving, _other_peer) = java_sound_recipient(&server, &world, "Leaving")?;
    for p in [&player, &leaving] {
        p.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
    }
    let chunks = [Vector2::new(0, 0), Vector2::new(64, 0)];
    load_player_regions(&world, &chunks).await?;
    let route = world
        .regions()
        .region_at(chunks[0])
        .ok_or("Missing region")?;
    let held = world.regions().owner(route)?.begin(route).await?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let mut ticks = std::pin::pin!(world.run_player_batches(
        vec![leaving.clone(), player.clone()],
        move |_, player| {
            let ctx = RegionContext::current().expect("Missing player context");
            observed
                .lock()
                .unwrap()
                .push((player.entity_id(), ctx.route()));
        }
    ));
    assert!(futures::poll!(&mut ticks).is_pending());
    leaving
        .client
        .java()
        .ok_or("Expected a Java client")?
        .close();
    let bridge = Vector2::new(32, 0);
    load_player_regions(&world, &[bridge]).await?;
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(5), ticks).await??;
    let merged = world
        .regions()
        .region_at(chunks[0])
        .ok_or("Missing merged region")?;
    assert_ne!(merged, route);
    assert_eq!(*calls.lock().unwrap(), [(player.entity_id(), merged)]);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn move_event_cannot_redirect_a_player_outside_the_locked_regions()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        entity::ai::test_support::{java_sound_recipient, regional_server},
        plugin::{
            BoxFuture, EventRwHandler, api::events::EventPriority,
            player::player_move::PlayerMoveEvent,
        },
        server::Server,
    };
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ClientPacket, MultiVersionJavaPacket, RawPacket, java::server::play::SPlayerPosition,
    };
    use pumpkin_util::math::vector2::Vector2;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    #[derive(Default)]
    struct Redirect(AtomicUsize);

    impl EventRwHandler<PlayerMoveEvent> for Redirect {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerMoveEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let x = if self.0.fetch_add(1, Relaxed) == 0 {
                    4096.0
                } else {
                    8192.0
                };
                event.to = Vector3::new(x, 64.0, 0.0);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, _peer) = java_sound_recipient(&server, &world, "Redirected")?;
    let initial = Vector3::new(0.0, 64.0, 0.0);
    player.get_entity().set_pos(initial);
    player.set_client_loaded(true);
    load_player_regions(&world, &[Vector2::new(0, 0), Vector2::new(256, 0)]).await?;
    let handler = Arc::new(Redirect::default());
    server
        .plugin_manager
        .register_blocking(handler.clone(), EventPriority::Normal, None);
    let mut data = Vec::new();
    SPlayerPosition {
        position: Vector3::new(1.0, 64.0, 0.0),
        collision: 0,
    }
    .write_packet_data(&mut data, &CURRENT_MC_VERSION)
    .unwrap();
    // The first redirect has a different owner. The second has no owner yet.
    assert!(world.regions().region_at(Vector2::new(512, 0)).is_none());
    for attempt in 1..=2 {
        player.inbound_packets.push(RawPacket {
            id: SPlayerPosition::to_id(CURRENT_MC_VERSION),
            payload: data.clone().into(),
        });
        world.process_player_packets(&server).await?;
        assert_eq!(handler.0.load(Relaxed), attempt);
        assert_eq!(player.get_entity().pos.load(), initial);
        assert!(player.awaiting_teleport.lock().unwrap().take().is_some());
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unloading_an_entity_releases_its_last_region_member()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(4096.0, 64.0, 0.0),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(cow.clone()));
    world.level.maintain_regions().await?;
    let member = cow.get_entity().region_member();
    let pos = cow.get_entity().chunk_pos.load();
    assert!(world.regions().region_for_member(member).is_some());
    world.remove_entities_in_chunks([pos]).await;
    world.level.maintain_regions().await?;
    assert!(world.regions().region_for_member(member).is_none());
    assert!(world.regions().region_at(pos).is_none());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_level_task_can_request_a_stop_but_cannot_join_its_own_shutdown()
-> Result<(), Box<dyn std::error::Error>> {
    use std::time::Duration;
    use tokio::time::timeout;
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.create_world(
        "secondary".into(),
        pumpkin_data::dimension::Dimension::OVERWORLD,
    );
    let task_server = server.clone();
    let target = world.clone();
    let attempt = world
        .level
        .spawn_task(async move {
            assert!(target.level.try_shutdown().await.is_err());
            assert!(target.shutdown().await.is_err());
            assert!(task_server.unload_world("secondary").await.is_err());
            task_server.shutdown().await;
        })
        .ok_or("level has no runtime")?;
    timeout(Duration::from_secs(2), attempt).await??;
    assert!(server.stop_token.is_cancelled());
    assert!(!world.level.cancel_token.is_cancelled());
    server.shutdown().await;
    assert!(world.level.cancel_token.is_cancelled());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_teleport_cannot_override_a_newer_request_or_enter_another_world()
-> Result<(), Box<dyn std::error::Error>> {
    use super::region::RegionAccessError;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;
    use std::time::Duration;

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let other = server.create_world(
        "other".into(),
        pumpkin_data::dimension::Dimension::OVERWORLD,
    );
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8., 64., 8.),
        &EntityType::COW,
    ));
    assert!(world.add_entity_silent(cow.clone()));
    let chunk = Vector2::new(256, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(256, 0));
    world.level.maintain_regions_for([chunk]).await?;
    let source = world
        .regions()
        .published_region_for_member(cow.get_entity().region_member())
        .ok_or("missing source")?;
    let destination = world
        .regions()
        .region_at(chunk)
        .ok_or("missing destination")?;
    let held = world
        .regions()
        .owner(destination)?
        .begin(destination)
        .await?;
    let newer = Vector3::new(9., 64., 8.);
    let old = Vector3::new(4104., 64., 8.);
    let origin = world.regions().owner(source)?.begin(source).await?;
    origin.context().execute(|| {
        assert!(matches!(
            other.request_plugin_teleport(cow.clone(), old, None, None),
            Err(RegionAccessError::OutsideRegion)
        ));
        world.request_plugin_teleport(cow.clone(), old, None, None)
    })?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !world.level.is_chunk_retained(&chunk) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    origin
        .context()
        .execute(|| world.request_plugin_teleport(cow.clone(), newer, None, None))?;
    drop(origin);
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), async {
        while world.level.is_chunk_retained(&chunk) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(Arc::ptr_eq(&cow.get_entity().world.load(), &world));
    assert_eq!(cow.get_entity().pos.load(), newer);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_spawn_during_a_recount_counts_once_towards_the_cap()
-> Result<(), Box<dyn std::error::Error>> {
    use super::natural_spawner::SpawnState;
    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8., 64., 8.),
        &EntityType::COW,
    ));
    let category = EntityType::COW.category;
    let chunks = (289 + category.max - 1) / category.max;
    world.refresh_spawn_state(|| {
        let state = SpawnState::new(chunks, &world.entities, &world);
        if world.entities.load().is_empty() {
            assert!(world.add_entity_silent(cow.clone()));
        }
        state
    });
    assert!(
        !world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    world.remove_entity(cow.as_ref());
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
async fn a_recount_during_registration_counts_the_entity_before_publication()
-> Result<(), Box<dyn std::error::Error>> {
    use super::natural_spawner::SpawnState;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct RecountingCow(Entity, AtomicBool);

    impl EntityBase for RecountingCow {
        fn get_entity(&self) -> &Entity {
            &self.0
        }

        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }

        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }

        fn get_mob(&self) -> Option<&dyn crate::entity::mob::Mob> {
            let world = self.0.world.load();
            // Replace the state while the first count is in progress.
            if !self.1.swap(true, Ordering::Relaxed) {
                let max = EntityType::COW.category.max;
                world.refresh_spawn_state(|| {
                    SpawnState::new((289 + max - 1) / max, &world.entities, &world)
                });
            }
            assert!(
                world.entities.load().is_empty(),
                "a removal can race the recount"
            );
            None
        }
    }

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let entity: Arc<dyn EntityBase> = Arc::new(RecountingCow(
        Entity::new(world.clone(), Vector3::new(8., 64., 8.), &EntityType::COW),
        AtomicBool::new(false),
    ));
    world.register_entity(&entity, None);
    let category = EntityType::COW.category;
    assert!(
        !world
            .spawn_state
            .load()
            .can_spawn_for_category_global(category)
    );
    world.unregister_entity(entity.as_ref());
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
async fn patrols_and_phantoms_can_be_enabled_during_precipitation()
-> Result<(), Box<dyn std::error::Error>> {
    use super::{Difficulty, Precipitation, TickingChunks};
    use pumpkin_data::dimension::Dimension;

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::regional_server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let set_rules = |enabled| {
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.difficulty = Difficulty::Normal;
            info.game_rules.spawn_mobs = true;
            info.game_rules.spawn_monsters = true;
            info.game_rules.spawn_patrols = enabled;
            info.game_rules.spawn_phantoms = enabled;
            info
        });
    };
    set_rules(false);
    world.cat_spawner.tick(&world);
    assert!(world.patrol_spawner.is_due());
    assert!(world.phantom_spawner.is_due());
    let plan = world.plan_weather_and_spawning(TickingChunks::default(), 0, true);
    assert!(matches!(plan.precipitation, Precipitation::Shared));
    set_rules(true);
    world.apply_weather_and_spawning(plan);
    assert!(!world.patrol_spawner.is_due());
    assert!(!world.phantom_spawner.is_due());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn an_ordered_player_batch_skips_a_departed_player_in_a_populated_chunk()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{java_sound_recipient, server};
    use pumpkin_util::math::vector2::Vector2;

    let folder = tempfile::tempdir()?;
    let server = server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (staying, _peer) = java_sound_recipient(&server, &world, "Staying")?;
    let (leaving, _other_peer) = java_sound_recipient(&server, &world, "Leaving")?;
    for p in [&staying, &leaving] {
        p.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
    }
    load_player_regions(&world, &[Vector2::new(0, 0)]).await?;
    let roster = world.players.load_full();
    world
        .remove_player(&leaving, false)
        .await
        .ok_or("Missing player")?;
    assert!(!leaving.client.closed());
    assert!(Arc::ptr_eq(&leaving.world(), &world));

    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = calls.clone();
    world
        .run_player_batches(Arc::unwrap_or_clone(roster), move |_, player| {
            observed.lock().unwrap().push(player.entity_id());
        })
        .await?;
    assert_eq!(*calls.lock().unwrap(), [staying.entity_id()]);
    server.shutdown().await;
    Ok(())
}
