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
    source
        .remove_player(&player, false)
        .await
        .ok_or("Player was not removed")?;
    destination.insert_player(&player);
    player.get_entity().set_world(destination.clone());
    player.get_entity().set_pos(Vector3::new(4096.0, 64.0, 0.0));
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
