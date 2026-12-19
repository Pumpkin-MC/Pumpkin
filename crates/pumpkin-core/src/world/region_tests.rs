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
    player
        .get_entity()
        .set_pos(Vector3::new(-4096.0, 64.0, 0.0));
    source.level.maintain_regions().await?;
    assert!(!source.regions().is_current(original));
    let target = Vector3::new(4096.0, 64.0, 0.0);
    player
        .teleport_world(destination.clone(), target, None, None)
        .await;
    assert!(Arc::ptr_eq(&player.get_entity().world.load(), &destination));
    assert_eq!(player.get_entity().pos.load(), target);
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
    let Some(crate::entity::Teleported::ToWorld(transferred)) =
        cow.get_entity().teleport_and_return(
            Vector3::new(4096.0, 64.0, 0.0),
            None,
            None,
            &destination,
            super::TeleportCause::Unknown,
        )
    else {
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
