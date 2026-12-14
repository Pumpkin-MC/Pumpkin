use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
};

use pumpkin_data::entity::EntityType;
use pumpkin_util::{
    Difficulty,
    math::{vector2::Vector2, vector3::Vector3},
};
use uuid::Uuid;

use crate::{
    entity::{
        Entity, EntityBase, RemovalReason, boss::wither::WitherEntity, living::LivingEntity,
        r#type::from_type,
    },
    server::Server,
};

use super::tnt_bench::test_server;

enum TickMarkerAction {
    SwitchDifficulty,
    ObserveWither { id: i32, present: Arc<AtomicBool> },
}

struct TickMarker(Entity, TickMarkerAction);

impl EntityBase for TickMarker {
    fn get_entity(&self) -> &Entity {
        &self.0
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
        let world = self.0.world.load();
        match &self.1 {
            // Publish the world-level update where a concurrent difficulty change would reach it.
            TickMarkerAction::SwitchDifficulty => world.set_difficulty(Difficulty::Peaceful),
            TickMarkerAction::ObserveWither { id, present } => {
                present.store(world.get_entity_by_id(*id).is_some(), Relaxed);
            }
        }
    }
}

/// A switch to Peaceful in the middle of an island tick must not discard a Wither before the
/// entities after it have run, and the Wither must still be discarded before its final
/// invulnerability tick.
#[tokio::test(flavor = "multi_thread")]
async fn late_peaceful_despawns_wither_before_explosion() -> Result<(), Box<dyn std::error::Error>>
{
    let server_dir = tempfile::tempdir()?;
    let server = test_server(server_dir.path()).await;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("the test server has no world")?;
    let chunk_pos = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk_pos, pumpkin_world::chunk::ChunkData::empty_sync(0, 0));
    world
        .forced_chunks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(chunk_pos);
    world.set_difficulty(Difficulty::Normal);

    let position = Vector3::new(0.5, 64.0, 0.5);
    let mut fixtures: Vec<Arc<dyn EntityBase>> = Vec::new();
    // Two separated groups let the planner split the entities into parallel islands.
    for height in [-112.0, 112.0] {
        for _ in 0..8 {
            fixtures.push(from_type(
                &EntityType::MARKER,
                position.add_raw(0.0, height, 0.0),
                &world,
                Uuid::new_v4(),
            ));
        }
    }
    // These three fixtures overlap in one island and tick in insertion order.
    fixtures.push(Arc::new(TickMarker(
        Entity::new(world.clone(), position, &EntityType::MARKER),
        TickMarkerAction::SwitchDifficulty,
    )));
    let wither = WitherEntity::new(Entity::new(world.clone(), position, &EntityType::WITHER));
    wither.set_invulnerable_ticks(1);
    fixtures.push(wither.clone());
    let present_during_tick = Arc::new(AtomicBool::new(false));
    fixtures.push(Arc::new(TickMarker(
        Entity::new(world.clone(), position, &EntityType::MARKER),
        TickMarkerAction::ObserveWither {
            id: wither.get_entity().entity_id,
            present: present_during_tick.clone(),
        },
    )));
    for entity in &fixtures {
        assert!(world.spawn_entity(entity.clone()), "fixture must spawn");
    }

    world.tick(&server).await?;

    assert!(
        present_during_tick.load(Relaxed),
        "the observer must see the Wither during the planned island tick"
    );
    let entity = wither.get_entity();
    assert_eq!(world.level_info.load().difficulty, Difficulty::Peaceful);
    assert_eq!(wither.get_invulnerable_ticks(), 1);
    assert_eq!(entity.tick_count.load(Relaxed), 1);
    assert!(entity.removal_reason.load() == Some(RemovalReason::Discarded));
    assert!(world.get_entity_by_id(entity.entity_id).is_none());

    world.level.shutdown().await;
    Ok(())
}
