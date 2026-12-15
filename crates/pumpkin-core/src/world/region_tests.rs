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
    let transferred = cow
        .get_entity()
        .teleport_and_return(Vector3::new(4096.0, 64.0, 0.0), None, None, &destination)
        .ok_or("Entity was not transferred")?;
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
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(10), transfer).await?;
    assert!(Arc::ptr_eq(&player.world(), &destination));
    assert!(source.get_player_by_uuid(player.gameprofile.id).is_none());
    assert!(
        destination
            .get_player_by_uuid(player.gameprofile.id)
            .is_some()
    );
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
    for x in [0, 64] {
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
        .maintain_regions_for([Vector2::new(0, 0), Vector2::new(64, 0)])
        .await?;
    let route = world
        .regions()
        .region_at(Vector2::new(0, 0))
        .ok_or("Missing player region")?;
    let owner = world.regions().owner(route)?;
    let held = owner.begin(route).await?;
    let mut completion = std::pin::pin!(world.run_player_chunk_job(
        player.clone(),
        vec![Vector2::new(0, 0)],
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
        move |world, (chunk, tick)| {
            let route = world.regions().region_at(chunk);
            assert_eq!(RegionContext::current().map(|ctx| ctx.route()), route);
            let _ = tx.send((route, tick));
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
