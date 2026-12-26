use crate::world::World;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::vector3::Vector3;
use std::sync::Arc;

/// An event that occurs when an entity is spawned into a world.
#[cancellable]
#[derive(Event, Clone)]
pub struct EntitySpawnEvent {
    /// The ID of the spawned entity.
    pub entity_id: i32,

    /// The registry name of the entity type.
    pub entity_type: String,

    /// The position where the entity is spawned.
    pub position: Vector3<f64>,

    /// The world in which the entity is spawned.
    pub world: Arc<World>,
}

impl EntitySpawnEvent {
    #[must_use]
    pub const fn new(
        entity_id: i32,
        entity_type: String,
        position: Vector3<f64>,
        world: Arc<World>,
    ) -> Self {
        Self {
            entity_id,
            entity_type,
            position,
            world,
            cancelled: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EntitySpawnEvent;
    use crate::{
        entity::{Entity, ai::test_support, decoration::end_crystal::EndCrystalEntity},
        plugin::{BoxFuture, EventPriority, EventRwHandler},
        server::Server,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_world::chunk::ChunkData;
    use std::sync::{Arc, Mutex, PoisonError};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_event_reports_namespaced_entity_type() -> Result<(), Box<dyn std::error::Error>>
    {
        struct Capture(Mutex<Option<String>>);
        impl EventRwHandler<EntitySpawnEvent> for Capture {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut EntitySpawnEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    *self.0.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(event.entity_type.clone());
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let capture = Arc::new(Capture(Mutex::new(None)));
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(capture.clone(), EventPriority::Normal, None);
        let entity = Arc::new(EndCrystalEntity::new(Entity::new(
            world.clone(),
            pos.to_f64(),
            &EntityType::END_CRYSTAL,
        )));
        assert!(world.spawn_entity(entity));
        let entity_type = capture
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let entity_type = entity_type
            .as_deref()
            .and_then(|name| name.strip_prefix("minecraft:"));
        assert_eq!(entity_type, Some(EntityType::END_CRYSTAL.resource_name));
        server.shutdown().await;
        Ok(())
    }
}
